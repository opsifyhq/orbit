// Disposable smart HTTP Git remote. Only a fixed test repository is served.
const { execFileSync } = require("node:child_process");
const { mkdtempSync, rmSync } = require("node:fs");
const root = mkdtempSync(require("node:os").tmpdir() + "/orbit-git-");
const repo = root + "/sample/docs.git";
const git = (...args) =>
  execFileSync("git", ["--git-dir=" + repo, ...args], {
    stdio: ["ignore", "pipe", "ignore"],
  });
execFileSync("git", ["init", "--bare", "-q", repo]);
git("config", "http.receivepack", "true");
let pushes = 0;
exports.handle = async (req, res) => {
  const path = new URL(req.url, "http://localhost");
  if (
    ![
      "/sample/docs.git/info/refs",
      "/sample/docs.git/git-receive-pack",
    ].includes(path.pathname)
  )
    return res.writeHead(404).end();
  const data = [];
  for await (const chunk of req) data.push(chunk);
  const input = Buffer.concat(data);
  const output = execFileSync("git", ["http-backend"], {
    input,
    env: {
      PATH: process.env.PATH,
      GIT_PROJECT_ROOT: root,
      GIT_HTTP_EXPORT_ALL: "1",
      PATH_INFO: path.pathname,
      REQUEST_METHOD: req.method,
      QUERY_STRING: path.search.slice(1),
      CONTENT_TYPE: req.headers["content-type"] ?? "",
      CONTENT_LENGTH: String(input.length),
    },
  });
  const i = output.indexOf("\r\n\r\n");
  for (const line of output.subarray(0, i).toString().split("\r\n")) {
    const [key, ...value] = line.split(": ");
    res.setHeader(key, value.join(": "));
  }
  if (req.method === "POST") pushes++;
  res.end(output.subarray(i + 4));
};
exports.pushes = () => pushes;
exports.verify = (sha) =>
  pushes === 1 && git("rev-parse", "--verify", "refs/heads/review").toString().trim() === sha;
exports.head = (branch) => {
  try {
    return git("rev-parse", "--verify", "refs/heads/" + branch).toString().trim();
  } catch {
    return null;
  }
};
exports.close = () => rmSync(root, { recursive: true });
