// Stand-ins for the two code hosts, behind one interface (#704).
//
// Each serves one repository: a real bare Git repository over smart HTTP and the part
// of the REST (and for GitHub, GraphQL) API that ORBIT uses for a policy run. Both
// refuse every request that does not carry the connection's credential, keep every
// request, and can lose or refuse the next write of a kind. Nothing here is GitHub or
// GitLab: a pass against these shows what ORBIT does, not that a code host accepts it.
//
// The interface the conformance suite uses:
//
//   kind, name, change        "github" | "gitlab", "GitHub" | "GitLab", "pull request" | ...
//   listen(), close()         start and stop; `origin` is set by listen()
//   connection()              the body that creates the ORBIT connection
//   capabilities              what the agent's binding is given
//   source(connectionId)      the provider part of a team's work source
//   key(issue)                the queue item's external key
//   direct(issue)             where a write would go without ORBIT: { remote, api }, the
//                             repository's Git address and the address of a note
//   log                       every request: { method, path, kind, ok, own }; `own` marks
//                             what the scripted agent sent by itself, without ORBIT
//   count(kind)               writes of a kind that reached the stand-in
//   head(branch)              the commit of a branch in the bare repository, or null
//   changes(branch)           change requests of a branch: { number, sha, closes }
//   labels(issue), notes(issue)
//   lose(kind, when)          the next write of a kind: "before" it is stored, "after"
//                             it is stored (the answer never arrives), "refuse" (403),
//                             or, for a change request, "garble": it is stored and the
//                             answer is a success that is not a change request
//   revoke(), restore()       the credential stops being accepted (401 to every
//                             request that carries it), and is accepted again
//   rename(path)              what an owner does: the repository gets another name and
//                             keeps its id; without an argument it gets its first name
//                             back. The address ORBIT was given keeps answering
//   offer(issue)              list the issue to the work source's poll
//   link(branch, issue)       what a person does: make the change request close the issue
//   remove(branch)            what a person does: delete the branch
//
// Kinds of write: "push", "change", "label", "note".
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const { createServer } = require("node:http");
const { tmpdir } = require("node:os");

const author = ["-c", "user.email=test@example.org", "-c", "user.name=test"];
const WRITER = 4100;

const read = async (req) => {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  return Buffer.concat(chunks);
};
const json = (res, status, value, headers = {}) => {
  res.writeHead(status, { "Content-Type": "application/json", ...headers });
  res.end(JSON.stringify(value));
};
// The password of a Basic authorization: what Git sends for the connection.
const basic = (req) => {
  const [scheme, value] = (req.headers.authorization ?? "").split(" ");
  if (scheme !== "Basic" || !value) return null;
  return Buffer.from(value, "base64").toString().split(":").slice(1).join(":");
};

// One bare repository with a default branch: a readme, a file to remove and a passing
// test. The same content for both code hosts.
function repository(path) {
  const root = mkdtempSync(tmpdir() + "/orbit-conformance-");
  const bare = root + "/" + path + ".git";
  const git = (...args) => execFileSync("git", ["--git-dir=" + bare, ...author, ...args], { encoding: "utf8" }).trim();
  execFileSync("git", ["init", "--bare", "-q", bare]);
  git("config", "http.receivepack", "true");
  execFileSync("git", ["init", "-q", "-b", "main", root + "/seed"]);
  writeFileSync(root + "/seed/README.md", "# Docs\n\nOld intro.\n");
  writeFileSync(root + "/seed/old.txt", "remove me\n");
  writeFileSync(root + "/seed/sum.test.js", 'require("node:test")("adds", () => require("node:assert").equal(1 + 1, 2));\n');
  execFileSync("git", ["-C", root + "/seed", "add", "-A"]);
  execFileSync("git", ["-C", root + "/seed", ...author, "commit", "-qm", "base"], { stdio: "ignore" });
  execFileSync("git", ["-C", root + "/seed", "push", "-q", bare, "main"], { stdio: "ignore" });
  git("symbolic-ref", "HEAD", "refs/heads/main");
  const rev = (name) => {
    try {
      return git("rev-parse", "--verify", "--quiet", name);
    } catch {
      return null;
    }
  };
  return {
    head: (branch) => rev("refs/heads/" + branch),
    tree: (sha) => rev(sha + "^{tree}"),
    remove: (branch) => git("update-ref", "-d", "refs/heads/" + branch),
    close: () => rmSync(root, { recursive: true, force: true }),
    // Git's own server program answers the smart HTTP requests.
    serve(req, res, url, input) {
      const output = execFileSync("git", ["http-backend"], {
        input,
        env: {
          PATH: process.env.PATH,
          GIT_PROJECT_ROOT: root,
          GIT_HTTP_EXPORT_ALL: "1",
          PATH_INFO: url.pathname,
          REQUEST_METHOD: req.method,
          QUERY_STRING: url.search.slice(1),
          CONTENT_TYPE: req.headers["content-type"] ?? "",
          CONTENT_LENGTH: String(input.length),
        },
      });
      const split = output.indexOf("\r\n\r\n");
      for (const line of output.subarray(0, split).toString().split("\r\n")) {
        const [key, ...value] = line.split(": ");
        if (key === "Status") res.statusCode = Number(value.join(": ").slice(0, 3));
        else res.setHeader(key, value.join(": "));
      }
      res.end(output.subarray(split + 4));
    },
  };
}

// What both stand-ins share: the request log, the issues, the faults.
function common(kind, name, change, path, token) {
  const repo = repository(path);
  const state = {
    kind,
    name,
    change,
    path,
    token,
    origin: null,
    log: [],
    issues: new Map(),
    offered: new Set(),
    requests: [],
    faults: {},
    revoked: false,
    repo,
  };
  const issue = (number) => {
    if (!state.issues.has(number)) state.issues.set(number, { labels: ["ready", "agent-in-progress"], notes: [] });
    return state.issues.get(number);
  };
  return {
    state,
    issue,
    // The fault set for the next write of a kind, taken once.
    fate(write) {
      const when = state.faults[write];
      delete state.faults[write];
      return when ?? null;
    },
    api: {
      kind,
      name,
      change,
      path,
      get origin() {
        return state.origin;
      },
      log: state.log,
      count: (write) => state.log.filter((entry) => entry.kind === write && entry.ok).length,
      head: repo.head,
      changes: (branch) =>
        state.requests
          .filter((request) => request.branch === branch)
          .map((request) => ({ number: request.number, sha: repo.head(request.branch), closes: request.closes })),
      labels: (number) => [...issue(number).labels],
      notes: (number) => issue(number).notes.map((note) => note.body),
      lose(write, when) {
        assert.ok(["before", "after", "refuse"].includes(when) || (write === "change" && when === "garble"));
        state.faults[write] = when;
      },
      revoke: () => void (state.revoked = true),
      restore: () => void (state.revoked = false),
      offer: (number) => {
        issue(number).labels = ["ready"];
        state.offered.add(number);
      },
      link(branch, number) {
        for (const request of state.requests) if (request.branch === branch) request.closes = number;
      },
      remove: repo.remove,
    },
  };
}

exports.github = () => {
  const TOKEN = "conformance-github-credential";
  const PATH = "sample/docs";
  const { state, issue, fate, api } = common("github", "GitHub", "pull request", PATH, TOKEN);
  // What the repository is called now. A renamed repository keeps answering at the
  // address ORBIT was given, as GitHub's redirects do, and reports its new name.
  const repository = { nameWithOwner: PATH };
  const server = createServer(async (req, res) => {
    const input = await read(req);
    const url = new URL(req.url, "http://localhost");
    const smart = url.pathname.startsWith("/" + PATH + ".git/");
    const sent = smart ? basic(req) : (req.headers.authorization ?? "").replace(/^(Bearer|token) /i, "");
    const ok = sent === TOKEN;
    const push = smart && req.method === "POST" && url.pathname.endsWith("/git-receive-pack");
    const entry = { method: req.method, path: url.pathname, ok, kind: push ? "push" : null, own: req.headers["x-bypass"] === "1" };
    state.log.push(entry);
    if (!ok) {
      if (smart) return res.writeHead(401, { "WWW-Authenticate": 'Basic realm="GitHub"' }).end();
      return json(res, 401, { message: "Bad credentials" });
    }
    // The right credential, no longer accepted. It is kept apart in the log from a
    // request that carried none.
    if (state.revoked) {
      entry.revoked = true;
      if (smart) return res.writeHead(401, { "WWW-Authenticate": 'Basic realm="GitHub"' }).end();
      return json(res, 401, { message: "Bad credentials" });
    }
    const pushed = push ? fate("push") : null;
    if (pushed === "refuse") return res.writeHead(403).end();
    if (pushed === "before") return req.socket.destroy();
    if (pushed === "after") {
      // The repository takes the push; the answer never leaves.
      state.repo.serve(req, { setHeader() {}, end() {} }, url, input);
      return req.socket.destroy();
    }
    if (smart) return state.repo.serve(req, res, url, input);
    const body = input.length ? JSON.parse(input.toString()) : null;
    const base = "/repos/" + PATH;
    if (req.method === "GET" && url.pathname === "/user") return json(res, 200, { id: WRITER, login: "fixture" });
    if (req.method === "GET" && url.pathname === base)
      return json(res, 200, { id: 1, html_url: state.origin + "/" + repository.nameWithOwner, full_name: repository.nameWithOwner, default_branch: "main", permissions: { pull: true, push: true } });
    if (req.method === "POST" && url.pathname === "/graphql") {
      const { branch } = body.variables;
      const head = state.repo.head(branch);
      const nodes = state.requests
        .filter((request) => request.branch === branch)
        .map((request) => ({
          number: request.number,
          fullDatabaseId: String(request.id),
          state: "OPEN",
          createdAt: request.at,
          baseRefName: "main",
          headRefName: request.branch,
          headRefOid: state.repo.head(request.branch),
          baseRepository: repository,
          headRepository: repository,
          closingIssuesReferences: {
            totalCount: request.closes ? 1 : 0,
            nodes: request.closes ? [{ number: request.closes, repository }] : [],
          },
        }));
      return json(res, 200, {
        data: {
          repository: {
            ...repository,
            branch: head ? { target: { oid: head } } : null,
            pullRequests: { totalCount: nodes.length, nodes },
          },
        },
      });
    }
    if (req.method === "GET" && url.pathname.startsWith(base + "/branches/")) {
      const branch = decodeURIComponent(url.pathname.slice((base + "/branches/").length));
      const sha = state.repo.head(branch);
      if (!sha) return json(res, 404, { message: "Branch not found" });
      return json(res, 200, { name: branch, commit: { sha, commit: { tree: { sha: state.repo.tree(sha) } } } });
    }
    if (url.pathname === base + "/pulls") {
      if (req.method === "GET") {
        const head = (url.searchParams.get("head") ?? "").split(":").pop();
        const list = state.requests.filter((request) => !head || request.branch === head);
        return json(
          res,
          200,
          list.map((request) => shown(request)),
        );
      }
      entry.kind = "change";
      const when = fate("change");
      if (when === "refuse") return json(res, 403, { message: "Resource not accessible by personal access token" });
      if (when === "before") return req.socket.destroy();
      const request = {
        number: 100 + state.requests.length,
        id: 2900000100 + state.requests.length,
        branch: body.head,
        closes: Number((body.body ?? "").match(/(?:Closes|Fixes|Resolves) #(\d+)/i)?.[1] ?? 0) || null,
        at: new Date().toISOString(),
      };
      state.requests.push(request);
      if (when === "after") return req.socket.destroy();
      if (when === "garble") return res.writeHead(201, { "Content-Type": "text/html" }).end("<html><body>Created</body></html>");
      return json(res, 201, shown(request));
    }
    function shown(request) {
      return {
        number: request.number,
        id: request.id,
        state: "open",
        html_url: "https://github.example/" + repository.nameWithOwner + "/pull/" + request.number,
        head: { ref: request.branch, sha: state.repo.head(request.branch), repo: { full_name: repository.nameWithOwner } },
        base: { ref: "main", sha: state.repo.head("main"), repo: { full_name: repository.nameWithOwner } },
      };
    }
    // The poll of the work source: open issues with the label it asks for.
    if (req.method === "GET" && url.pathname === base + "/issues") {
      const wanted = (url.searchParams.get("labels") ?? "").split(",").filter(Boolean);
      const list = [...state.offered].filter((number) => wanted.every((label) => issue(number).labels.includes(label)));
      return json(res, 200, list.map(record));
    }
    function record(number) {
      return {
        number,
        id: 5000 + number,
        state: "open",
        title: "Fixture issue " + number,
        body: "",
        html_url: "https://github.example/" + repository.nameWithOwner + "/issues/" + number,
        labels: issue(number).labels.map((label) => ({ name: label })),
      };
    }
    const match = url.pathname.match(new RegExp("^" + base + "/issues/(\\d+)(?:/(labels|comments)(?:/(.+))?)?$"));
    if (!match) return json(res, 404, { message: "Not Found" });
    const number = Number(match[1]);
    const subject = issue(number);
    if (match[2] === "labels") {
      if (req.method !== "GET") {
        entry.kind = "label";
        const when = fate("label");
        if (when === "refuse") return json(res, 403, { message: "Forbidden" });
        if (when === "before") return req.socket.destroy();
        if (req.method === "POST") for (const label of body.labels) if (!subject.labels.includes(label)) subject.labels.push(label);
        if (req.method === "DELETE") subject.labels = subject.labels.filter((label) => label !== decodeURIComponent(match[3]));
        if (when === "after") return req.socket.destroy();
      }
      return json(res, 200, subject.labels.map((label) => ({ name: label })));
    }
    if (match[2] === "comments") {
      if (req.method === "POST") {
        entry.kind = "note";
        const when = fate("note");
        if (when === "refuse") return json(res, 403, { message: "Forbidden" });
        if (when === "before") return req.socket.destroy();
        subject.notes.push({ id: subject.notes.length + 1, body: body.body, user: { id: WRITER }, created_at: new Date().toISOString() });
        if (when === "after") return req.socket.destroy();
        return json(res, 201, subject.notes.at(-1));
      }
      return json(res, 200, subject.notes);
    }
    return json(res, 200, record(number));
  });
  return {
    ...api,
    listen: () =>
      new Promise((resolve) =>
        server.listen(0, "127.0.0.1", () => {
          state.origin = "http://127.0.0.1:" + server.address().port;
          resolve(state.origin);
        }),
      ),
    close() {
      server.close();
      state.repo.close();
    },
    connection: () => ({
      name: "GitHub fixture",
      connectorSlug: "github",
      credential: TOKEN,
      config: { baseUrl: state.origin, cloneBaseUrl: state.origin, defaultRepository: PATH, allowedRepositories: [PATH] },
    }),
    capabilities: ["repo.checkout", "repo.push", "pulls.create"],
    source: (connectionId) => ({ provider: "github", connectionId, repository: PATH }),
    key: (number) => PATH + "#" + number,
    rename: (to) => void (repository.nameWithOwner = to ?? PATH),
    direct: (number) => ({ remote: state.origin + "/" + PATH + ".git", api: state.origin + "/repos/" + PATH + "/issues/" + number + "/comments" }),
    // What the scripted agent calls through the broker.
    push: "github_repo_push",
    open: (branch, closes) => [
      "github_pulls_create",
      { owner: "sample", repo: "docs", head: branch, base: "main", title: "Fix the intro", body: closes ? "Closes #" + closes : "A fix." },
    ],
  };
};

// `site` is the address this instance reports for itself in its links, as a real one
// does from its configured external address. A second instance has another (#700).
exports.gitlab = (site = "gitlab.example") => {
  const TOKEN = "conformance-gitlab-credential";
  const PATH = "sample/platform/docs";
  const ID = 4242;
  const { state, issue, fate, api } = common("gitlab", "GitLab", "merge request", PATH, TOKEN);
  // What the project is called now. Its id stays; the address ORBIT was given keeps
  // answering, as GitLab's redirects do.
  const now = { path: PATH };
  const server = createServer(async (req, res) => {
    const input = await read(req);
    const url = new URL(req.url, "http://localhost");
    const smart = url.pathname.startsWith("/" + PATH + ".git/");
    const sent = smart ? basic(req) : req.headers["private-token"];
    const ok = sent === TOKEN;
    const push = smart && req.method === "POST" && url.pathname.endsWith("/git-receive-pack");
    const entry = { method: req.method, path: url.pathname, ok, kind: push ? "push" : null, own: req.headers["x-bypass"] === "1" };
    state.log.push(entry);
    if (!ok) {
      if (smart) return res.writeHead(401, { "WWW-Authenticate": 'Basic realm="GitLab"' }).end();
      return json(res, 401, { message: "401 Unauthorized" });
    }
    if (state.revoked) {
      entry.revoked = true;
      if (smart) return res.writeHead(401, { "WWW-Authenticate": 'Basic realm="GitLab"' }).end();
      return json(res, 401, { message: "401 Unauthorized" });
    }
    const pushed = push ? fate("push") : null;
    if (pushed === "refuse") return res.writeHead(403).end();
    if (pushed === "before") return req.socket.destroy();
    if (pushed === "after") {
      // The repository takes the push; the answer never leaves.
      state.repo.serve(req, { setHeader() {}, end() {} }, url, input);
      return req.socket.destroy();
    }
    if (smart) return state.repo.serve(req, res, url, input);
    const body = input.length ? JSON.parse(input.toString()) : {};
    if (url.pathname === "/api/v4/version") return json(res, 200, { version: "0.0.0-stand-in", revision: "fixture" });
    if (req.method === "GET" && url.pathname === "/api/v4/user") return json(res, 200, { id: WRITER, username: "fixture" });
    const byPath = "/api/v4/projects/" + encodeURIComponent(PATH);
    const byId = "/api/v4/projects/" + ID;
    if (req.method === "GET" && [byPath, byId].includes(url.pathname))
      return json(res, 200, {
        id: ID,
        path_with_namespace: now.path,
        web_url: "https://" + site + "/" + now.path,
        default_branch: "main",
        autoclose_referenced_issues: true,
        permissions: { project_access: { access_level: 30 }, group_access: null },
      });
    // Every other address is read by path or by id alike.
    const pathname = url.pathname.startsWith(byPath) ? byId + url.pathname.slice(byPath.length) : url.pathname;
    if (req.method === "GET" && pathname.startsWith(byId + "/repository/branches/")) {
      const branch = decodeURIComponent(pathname.slice((byId + "/repository/branches/").length));
      const commit = state.repo.head(branch);
      return commit ? json(res, 200, { name: branch, commit: { id: commit } }) : json(res, 404, { message: "404 Branch Not Found" });
    }
    const shown = (request) => ({
      id: 9000 + request.number,
      iid: request.number,
      title: request.title,
      description: request.description,
      state: "opened",
      created_at: request.at,
      project_id: ID,
      source_project_id: ID,
      target_project_id: ID,
      source_branch: request.branch,
      target_branch: "main",
      sha: state.repo.head(request.branch),
      diff_refs: null,
      web_url: "https://" + site + "/" + now.path + "/-/merge_requests/" + request.number,
    });
    const all = byId + "/merge_requests";
    if (req.method === "POST" && pathname === all) {
      entry.kind = "change";
      const when = fate("change");
      if (when === "refuse") return json(res, 403, { message: "403 Forbidden" });
      if (when === "before") return req.socket.destroy();
      const request = {
        number: state.requests.length + 1,
        branch: body.source_branch,
        title: body.title,
        description: body.description ?? null,
        closes: Number((body.description ?? "").match(/(?:Closes|Fixes|Resolves) #(\d+)/i)?.[1] ?? 0) || null,
        at: new Date().toISOString(),
      };
      state.requests.push(request);
      if (when === "after") return req.socket.destroy();
      if (when === "garble") return res.writeHead(201, { "Content-Type": "text/html" }).end("<html><body>Created</body></html>");
      return json(res, 201, shown(request));
    }
    if (req.method === "GET" && pathname === all) {
      const branch = url.searchParams.get("source_branch");
      return json(res, 200, state.requests.filter((request) => !branch || request.branch === branch).map(shown), { "x-next-page": "" });
    }
    if (req.method === "GET" && pathname.startsWith(all + "/")) {
      const [number, rest] = pathname.slice(all.length + 1).split("/");
      const request = state.requests.find((candidate) => candidate.number === Number(number));
      if (!request) return json(res, 404, { message: "404 Not found" });
      if (rest === "closes_issues")
        return json(res, 200, request.closes ? [{ id: 7000 + request.closes, iid: request.closes, project_id: ID, state: "opened" }] : []);
      return json(res, 200, shown(request));
    }
    const record = (number) => ({
      id: 7000 + number,
      iid: number,
      project_id: ID,
      title: "Fixture issue " + number,
      description: "",
      state: "opened",
      labels: [...issue(number).labels],
      references: { short: "#" + number, relative: "#" + number, full: now.path + "#" + number },
      web_url: "https://" + site + "/" + now.path + "/-/issues/" + number,
    });
    const issues = byId + "/issues";
    if (req.method === "GET" && pathname === issues) {
      const wanted = (url.searchParams.get("labels") ?? "").split(",").filter(Boolean);
      const list = [...state.offered].filter((number) => wanted.every((label) => issue(number).labels.includes(label)));
      return json(res, 200, list.map(record), { "x-next-page": "" });
    }
    const match = pathname.startsWith(issues + "/") ? pathname.slice(issues.length + 1).split("/") : [];
    const number = Number(match[0]);
    if (!number) return json(res, 404, { message: "404 Not found" });
    const subject = issue(number);
    if (match[1] === "notes") {
      if (req.method === "POST") {
        entry.kind = "note";
        const when = fate("note");
        if (when === "refuse") return json(res, 403, { message: "403 Forbidden" });
        if (when === "before") return req.socket.destroy();
        subject.notes.push({ id: subject.notes.length + 1, body: body.body, author: { id: WRITER }, created_at: new Date().toISOString() });
        if (when === "after") return req.socket.destroy();
        return json(res, 201, subject.notes.at(-1));
      }
      return json(res, 200, subject.notes, { "x-next-page": "" });
    }
    if (req.method === "PUT") {
      entry.kind = "label";
      const when = fate("label");
      if (when === "refuse") return json(res, 403, { message: "403 Forbidden" });
      if (when === "before") return req.socket.destroy();
      const list = (value) => (value ? value.split(",") : []);
      const [add, remove] = [list(body.add_labels), list(body.remove_labels)];
      subject.labels = [...subject.labels.filter((label) => !remove.includes(label) && !add.includes(label)), ...add];
      if (when === "after") return req.socket.destroy();
    }
    return json(res, 200, record(number));
  });
  return {
    ...api,
    listen: () =>
      new Promise((resolve) =>
        server.listen(0, "127.0.0.1", () => {
          state.origin = "http://127.0.0.1:" + server.address().port;
          resolve(state.origin);
        }),
      ),
    close() {
      server.close();
      state.repo.close();
    },
    connection: () => ({
      name: "GitLab fixture",
      connectorSlug: "gitlab",
      credential: TOKEN,
      config: { baseUrl: state.origin + "/api/v4", cloneBaseUrl: state.origin, allowedProjects: [PATH] },
    }),
    capabilities: ["repo.checkout", "repo.push", "merge_requests.create"],
    source: (connectionId) => ({ provider: "gitlab", connectionId, project: PATH, labels: ["ready"] }),
    key: (number) => PATH + "#" + number,
    rename: (to) => void (now.path = to ?? PATH),
    direct: (number) => ({ remote: state.origin + "/" + PATH + ".git", api: state.origin + "/api/v4/projects/" + ID + "/issues/" + number + "/notes" }),
    push: "gitlab_repo_push",
    open: (branch, closes) => [
      "gitlab_merge_requests_create",
      { sourceBranch: branch, targetBranch: "main", title: "Fix the intro", ...(closes ? { description: "Closes #" + closes } : {}) },
    ],
  };
};
