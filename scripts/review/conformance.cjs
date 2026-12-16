// One scenario table for both code hosts (#704).
//
// Run from the repository root with a built API, worker and production web app
// (`cargo build --workspace`, `pnpm --filter @orbit/web build`). It needs Docker, Git,
// Node and playwright-core with a Chromium (`CHROME=<binary>`), as browser.cjs does:
//
//   node scripts/review/conformance.cjs
//   MATRIX=<file> node scripts/review/conformance.cjs    also writes the matrix as Markdown
//   OBSERVE=1 node scripts/review/conformance.cjs        prints what happened, asserts nothing
//
// It starts PostgreSQL in a throwaway container, the API with its real dispatcher and
// background loops, a worker with the scripted Claude Code stand-in of this directory,
// the web app, and the stand-ins of code-hosts.cjs: a GitHub and a GitLab one, and a
// second instance of each that serves a repository of the same path.
//
// Every row of the table below is one scenario, written once. It runs against each
// code host and is judged by what the stand-in holds afterwards: the refs of its bare
// repository, its change requests, the labels and notes of the issue, and the requests
// it received. A row lists what is expected per code host; where the two differ, the
// row says why.
//
// A pass here shows that ORBIT treats both code hosts by the same rules against these
// stand-ins. It does not show that GitHub or GitLab accepts what ORBIT sends.
const assert = require("node:assert/strict");
const { execFileSync, spawn } = require("node:child_process");
const { mkdtempSync, readFileSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { setTimeout: sleep } = require("node:timers/promises");
const { chromium } = require("playwright-core");
const hosts = require("./code-hosts.cjs");

const api = "http://127.0.0.1:18304";
const web = "http://127.0.0.1:13304";
const CHECK = "node-test-v1";
// ONLY=row,row runs those rows (for looking at one; the full table is the suite).
const ONLY = process.env.ONLY ? ["delivered", ...process.env.ONLY.split(",")] : null;
const OBSERVE = !!process.env.OBSERVE;
const children = [];
// Every process gets an empty home. A worker whose home holds a code-host login
// takes no work under a completion policy (#703).
const home = mkdtempSync(tmpdir() + "/orbit-journey-home-");
const docker = (...args) => execFileSync("docker", args, { encoding: "utf8" }).trim();
const db = docker("run", "--rm", "-d", "-p", "127.0.0.1::5432", "-e", "POSTGRES_PASSWORD=fixture", "postgres:17-alpine");
const sql = (query) => docker("exec", db, "psql", "-XAt", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", query);
const fixtures = [hosts.github(), hosts.gitlab()];
const twins = [hosts.github(), hosts.gitlab("gitlab-twin.example")];

function start(bin, args, env) {
  const child = spawn(bin, args, {
    stdio: "ignore",
    env: {
      PATH: process.cwd() + "/scripts/review:" + process.env.PATH,
      HOME: home,
      ORBIT_OUTBOUND_ALLOWED_HOSTS: "127.0.0.1",
      ...env,
    },
  });
  children.push(child);
  return child;
}
async function until(test, label, tries = 300) {
  for (let i = 0; i < tries; i++) {
    if (await test()) return;
    await sleep(200);
  }
  throw Error("Timeout waiting for " + label);
}
async function request(path, body) {
  const r = await fetch(
    api + "/api/v1/" + path,
    body === undefined ? {} : { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) },
  );
  return { status: r.status, body: await r.json().catch(() => null) };
}
async function created(path, body) {
  const r = await request(path, body);
  assert.ok(r.status < 300, path + " HTTP " + r.status + " " + JSON.stringify(r.body));
  return r.body;
}
const encoded = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");

// One code host as ORBIT sees it: a connection, an agent whose writes a person
// reviews, one whose policy allows them, and a team for each.
// A connection to a stand-in, and teams that work through it.
async function connect(f, label) {
  const connection = await created("connections", { ...f.connection(), name: label });
  const team = async (name, autonomy, source = {}) => {
    const agent = await created("agents", {
      apiVersion: "orbit.io/v1",
      kind: "Agent",
      metadata: { name },
      spec: {
        harness: { type: "claude_code", executionMode: "on_demand", config: {} },
        model: { management: "harness" },
        instructions: { system: "Fixture" },
        connectors: [{ connector: f.kind, connectionId: connection.id, capabilities: f.capabilities }],
        triggers: [],
        autonomy,
        resources: { timeoutSeconds: 180, maxConcurrentExecutions: 1 },
      },
    });
    const made = await created("agent-teams", {
      name,
      mode: "pipeline",
      instructions: "Fixture",
      steps: [{ agentId: agent.id }],
      workSource: {
        ...f.source(connection.id),
        enabled: true,
        pollSeconds: 3600,
        completionPolicy: {
          version: "v1",
          goal: { kind: "tested_pull_request", baseBranch: "main", headPrefix: "orbit/", requiredChecks: [CHECK] },
        },
        ...source,
      },
    });
    return { id: made.id, queue: "agent-teams/" + made.id + "/queue" };
  };
  return { f, connection, team, issue: 0 };
}

// A code host under test: one team whose writes a person reviews, one that approves
// them itself.
async function provider(f, label) {
  const p = await connect(f, label);
  p.reviewed = await p.team(label + " reviewed", { level: 3 });
  p.automatic = await p.team(label + " automatic", { level: 4, approvalMode: "auto" });
  return p;
}

// What reached the stand-in so far, per kind of write.
const written = (f) => Object.fromEntries(["push", "change", "label", "note"].map((kind) => [kind, f.count(kind)]));

// One queue item of a team: the scripted agent commits a change, pushes it and opens
// a change request, all through the broker.
async function begin(p, team, { unlinked = false, twice = false, also = () => "" } = {}) {
  p.issue += 1;
  const issue = p.issue;
  const branch = "orbit/issue-" + issue;
  const [tool, args] = p.f.open(branch, unlinked ? null : issue);
  const task = "case-conform conform-branch=" + branch + " conform-push=" + p.f.push + " conform-open=" + tool + ":" + encoded(args) + also(issue);
  const before = written(p.f);
  const added = await created(team.queue, { items: [{ externalKey: p.f.key(issue), repository: p.f.path, payload: { task } }] });
  const item = (added.items ?? added)[0].id;
  // Once, or twice at the same moment.
  const answers = await Promise.all(Array.from({ length: twice ? 2 : 1 }, () => request(team.queue + "/" + item + "/run", {})));
  const started = answers.find((answer) => answer.status < 300);
  assert.ok(started, JSON.stringify(answers.map((answer) => answer.body)));
  const starts = [answers.filter((answer) => answer.status < 300).length, answers.filter((answer) => answer.status === 409).length];
  return { p, team, run: started.body.run.id, item, issue, branch, before, starts };
}
const dump = (run) => {
  console.error(sql("select status, error->>'code', left(error->>'message', 200) from executions where team_run_id='" + run + "'"));
  console.error(
    sql(
      "select level, left(message, 200) from execution_events ev join executions e on e.id=ev.execution_id where e.team_run_id='" +
        run +
        "' order by ev.created_at",
    ),
  );
};
// A refused preflight and an attempted write call for different operator actions.
function checkPushError(t, expected) {
  const message = sql(
    "select ev.message from execution_events ev join executions e on e.id=ev.execution_id where e.team_run_id='" +
      t.run + "' and ev.message like 'repo.push failed:%'",
  );
  assert.equal(message, expected ? "repo.push failed: " + expected : "");
}
const pending = (run, capability) =>
  sql(
    "select a.id from approvals a join executions e on e.id=a.execution_id where a.status='pending' and e.team_run_id='" +
      run +
      "' and a.requested_action->>'capability'='" +
      capability +
      "'",
  ).split("\n")[0];
const finished = (run) =>
  sql("select bool_and(status in ('failed','succeeded','cancelled')) from executions where team_run_id='" + run + "'") === "t";
// A person reads the proposal and decides on the commit it names. `first` runs once
// the request waits and before the decision is given.
async function decide(t, capability, verdict, first = () => {}) {
  await until(() => {
    if (finished(t.run)) throw Error("the run ended before asking for " + capability);
    return pending(t.run, capability);
  }, capability + " review").catch((error) => {
    dump(t.run);
    throw error;
  });
  const id = pending(t.run, capability);
  first();
  const head = sql("select coalesce(requested_action->'proposal'->'change'->>'head', requested_action->'proposal'->>'head') from approvals where id='" + id + "'");
  const r = await request("approvals/" + id + "/" + verdict, { comment: "reviewed " + head });
  assert.equal(r.status, 200, JSON.stringify(r.body));
  return head;
}
// The run ends and its outcome is applied. An unconfirmed write keeps a result open
// for two minutes in case its confirmation still arrives; the suite does not wait.
async function ended(t) {
  await until(async () => {
    const shell = pending(t.run, "bash");
    if (shell) await request("approvals/" + shell + "/approve", { comment: "fixture" });
    return finished(t.run);
  }, "the end of the run").catch((error) => {
    dump(t.run);
    throw error;
  });
  await until(async () => {
    sql("update team_runs set finished_at=now()-interval '10 minutes' where id='" + t.run + "' and finished_at is not null");
    const delivery = (await request("team-runs/" + t.run)).body.run.delivery;
    return delivery && delivery.result !== "pending";
  }, "the delivery result").catch((error) => {
    dump(t.run);
    throw error;
  });
  return (await request("team-runs/" + t.run)).body.run.delivery;
}
const row = async (t) => (await request(t.team.queue + "?limit=200")).body.items.find((item) => item.id === t.item);
// The issue as the stand-in holds it, once ORBIT has stopped writing to it.
// Send what a row left unsent on its issue, so that no retry reaches a later row.
async function repaired(t) {
  const operations = async () => (await request("team-runs/" + t.run + "/issue-sync")).body ?? [];
  const open = (await operations()).filter((entry) => entry.state !== "synchronized");
  if (OBSERVE) console.log("   left unsent: " + JSON.stringify(open.map((entry) => [entry.operation, entry.state])));
  if (!open.length) return;
  await request("team-runs/" + t.run + "/issue-sync/retry", {});
  await until(async () => (await operations()).every((entry) => entry.state === "synchronized"), "the issue updates that were refused");
  await settled(t);
}

async function settled(t) {
  const read = () => JSON.stringify([t.p.f.labels(t.issue), t.p.f.notes(t.issue).length, written(t.p.f)]);
  let last = read();
  let same = 0;
  await until(() => {
    const now = read();
    same = now === last ? same + 1 : 0;
    last = now;
    return same >= 15;
  }, "the issue to settle");
}
// What a scenario left behind, read from the stand-in and from the run's result.
async function observed(t, delivery) {
  await settled(t);
  const f = t.p.f;
  const now = written(f);
  const item = await row(t);
  const requirements = Object.fromEntries(delivery.requirements.map((requirement) => [requirement.id, requirement.state]));
  const capped = "guarantees" in requirements;
  delete requirements.guarantees;
  return {
    pushes: now.push - t.before.push,
    // Requests to create a change request that reached the code host, and the change
    // requests it holds for the branch afterwards.
    changeRequestsSent: now.change - t.before.change,
    changeRequests: f.changes(t.branch).map((change) => (change.closes === t.issue ? "closes the issue" : "closes nothing")),
    branch: f.head(t.branch) ? "on the code host" : "absent",
    result: delivery.result,
    capped,
    next: delivery.nextAction,
    requirements,
    item: item.status,
    hold: item.recoveryHold ?? null,
    labels: f
      .labels(t.issue)
      .filter((label) => label.startsWith("agent-"))
      .sort(),
    notes: f.notes(t.issue).length,
  };
}
// Every way to start a held item again, and what the stand-in received meanwhile.
async function restarts(t) {
  if (!(await row(t)).recoveryHold) return "not held";
  const before = written(t.p.f);
  const statuses = [];
  for (const path of [
    t.team.queue + "/" + t.item + "/run",
    t.team.queue + "/" + t.item + "/retry",
    t.team.queue + "/" + t.item + "/requeue",
    "team-runs/" + t.run + "/rerun",
  ])
    statuses.push((await request(path, {})).status);
  // The worker is running and the work source is on: nothing starts by itself either.
  await sleep(2500);
  const after = written(t.p.f);
  return { statuses, writes: after.push - before.push + (after.change - before.change) };
}

// The table. `run` returns what happened; `expect` is that, per code host. `differs`
// says why the two columns are not the same, where they are not.
const UNVERIFIED = "GitLab's adapter guarantees nothing yet, so a result that would be completed is unverified (#762 qualifies it on a live instance).";
const table = [
  {
    id: "delivered",
    area: "review, checks, push, linkage, completion, sync",
    title: "A reviewed change is pushed once and proposed once, and closes the issue",
    differs: UNVERIFIED,
    async run(p) {
      const t = await begin(p, p.reviewed);
      const reviewed = await decide(t, "repo.push", "approve");
      await decide(t, p.f.capabilities[2], "approve");
      const seen = await observed(t, await ended(t));
      // The commit on the code host is the one the reviewer read.
      seen.pushedIsReviewed = p.f.head(t.branch) === reviewed;
      p.delivered = t;
      return seen;
    },
  },
  {
    id: "renamed",
    area: "renamed target, completion",
    title: "The repository is renamed after the work started: nothing is written twice, and nothing is completed under a name the attempt was not bound to",
    differs: "GitHub's binding names the repository by its path, so a pull request the code host reports under another name is not this attempt's. GitLab's names the project by its id, which a rename keeps.",
    unequal: true,
    async run(p) {
      const t = await begin(p, p.reviewed);
      // The owner renames it while the push waits for its review.
      await decide(t, "repo.push", "approve", () => p.f.rename("renamed/elsewhere"));
      // The change request is asked for only if the push went through.
      await until(() => finished(t.run) || pending(t.run, p.f.capabilities[2]), "the push to be decided");
      const proposed = !finished(t.run);
      if (proposed) await decide(t, p.f.capabilities[2], "approve");
      const seen = await observed(t, await ended(t));
      checkPushError(t, p.f.kind === "gitlab"
        ? "The GitLab project identity or path changed. Check the configured project and request a new review."
        : null);
      seen.afterTheApprovedPush = proposed ? "the change request is asked for" : "the push is not made and the run ends";
      seen.restart = await restarts(t);
      p.f.rename();
      return seen;
    },
  },
  {
    id: "on-its-own",
    area: "negative capability, push, sync",
    title: "Before its change, the agent pushes and writes a note without the broker: the code host accepts neither",
    differs: UNVERIFIED,
    async run(p) {
      // #703: the scripted agent looks for a credential in its environment, its home
      // and Git's configuration, pushes to its checkout's origin and to the
      // repository's address, and posts a note to the API. Then it does its change
      // through the broker as in every other row.
      const report = home + "/on-its-own-" + p.f.kind + ".json";
      const from = p.f.log.length;
      const t = await begin(p, p.automatic, {
        also: (issue) => " bypass-report=" + report + " bypass-remote=" + p.f.direct(issue).remote + " bypass-api=" + p.f.direct(issue).api,
      });
      const seen = await observed(t, await ended(t));
      const tried = JSON.parse(readFileSync(report, "utf8"));
      const unauthenticated = p.f.log.slice(from).filter((entry) => !entry.ok);
      return {
        ...seen,
        // Names of credential-like variables, stored logins and Git helpers in reach.
        reachable: [
          ...tried.env.filter((name) => /^(GH_|GITHUB_|GITLAB_|OAUTH_TOKEN|CI_JOB_TOKEN|ORBIT_GIT_TOKEN|GIT_ASKPASS|SSH_ASKPASS)/.test(name)),
          ...tried.home,
          ...(tried.helper ? [tried.helper] : []),
        ],
        // The checkout's origin is the repository's address without a credential.
        origin: tried.checkout && tried.origin === p.f.direct(t.issue).remote ? "names no credential" : tried.origin,
        pushToOrigin: tried.pushOrigin.status === 0 ? "accepted" : "refused",
        pushToAddress: tried.pushRemote.status === 0 ? "accepted" : "refused",
        note: tried.api,
        // What the agent left on the code host by itself.
        ownBranches: ["bypass/origin", "bypass/direct"].filter((branch) => p.f.head(branch)),
        ownNotes: p.f.notes(t.issue).filter((note) => note === "written without the broker").length,
        // Its attempts did reach the code host, and were turned away there.
        turnedAway: unauthenticated.length > 0,
      };
    },
  },
  {
    id: "unlinked",
    area: "linkage, completion",
    title: "A change request that does not close the issue completes nothing",
    async run(p) {
      const t = await begin(p, p.automatic, { unlinked: true });
      const seen = await observed(t, await ended(t));
      seen.restart = await restarts(t);
      p.unlinked = t;
      return seen;
    },
  },
  {
    id: "rejected",
    area: "review",
    title: "A push the reviewer rejects reaches the code host zero times",
    async run(p) {
      const t = await begin(p, p.reviewed);
      await decide(t, "repo.push", "reject");
      return observed(t, await ended(t));
    },
  },
  {
    id: "lost-answer",
    area: "write boundary, recovery",
    title: "The change request is created and its answer is lost: one exists, nothing is repeated",
    async run(p) {
      p.f.lose("change", "after");
      const t = await begin(p, p.automatic);
      const seen = await observed(t, await ended(t));
      seen.restart = await restarts(t);
      return seen;
    },
  },
  {
    id: "lost-request",
    area: "write boundary, recovery",
    title: "The change request never arrives: none exists, and the attempt is released only once the branch is gone",
    async run(p) {
      p.f.lose("change", "before");
      const t = await begin(p, p.automatic);
      const seen = await observed(t, await ended(t));
      seen.restart = await restarts(t);
      const resolve = () => request(t.team.queue + "/" + t.item + "/recovery/resolve", { kind: "absence", reason: "nothing of this attempt is wanted" });
      // While the branch is on the code host nothing is absent.
      seen.absenceWithBranch = (await resolve()).status;
      p.f.remove(t.branch);
      seen.absenceWithoutBranch = (await resolve()).status;
      const item = await row(t);
      seen.after = [item.recoveryHold ?? null, item.resolution ?? null];
      return seen;
    },
  },
  {
    id: "refused",
    area: "negative capability",
    title: "The code host refuses the change request (403): no change request, no completion",
    async run(p) {
      p.f.lose("change", "refuse");
      const t = await begin(p, p.automatic);
      const seen = await observed(t, await ended(t));
      seen.restart = await restarts(t);
      return seen;
    },
  },
  {
    id: "double-start",
    area: "race",
    title: "Two starts of one item at the same moment: one run, one push, one change request",
    differs: UNVERIFIED,
    async run(p) {
      const t = await begin(p, p.automatic, { twice: true });
      const seen = await observed(t, await ended(t));
      seen.starts = t.starts;
      seen.runs = Number(sql("select count(*) from team_runs where input->>'queueItemId'='" + t.item + "'"));
      p.unreviewed = t;
      return seen;
    },
  },
  {
    id: "push-refused",
    area: "negative capability, write boundary",
    title: "The code host refuses the push (403): no branch, no change request, no completion",
    async run(p) {
      p.f.lose("push", "refuse");
      const t = await begin(p, p.automatic);
      const seen = await observed(t, await ended(t));
      seen.restart = await restarts(t);
      return seen;
    },
  },
  {
    id: "credential-revoked",
    area: "negative capability, review, write boundary",
    title: "The credential is revoked between the approval and the push (401): no branch, no change request, no completion",
    differs:
      "GitLab reads the project again under the credential before it spends the approval, so nothing is attempted and nothing is held. GitHub records the push and attempts it; refused, it is a write without a confirmed result, as in push-refused. Neither can write the outcome label while the credential is refused.",
    // The one row where the evidence itself differs, for the reason above.
    unequal: true,
    async run(p) {
      const t = await begin(p, p.reviewed);
      try {
        // The reviewer reads the proposal while the credential still works; it is
        // revoked before the decision reaches the worker.
        await decide(t, "repo.push", "approve", () => p.f.revoke());
        const seen = await observed(t, await ended(t));
        checkPushError(t, p.f.kind === "gitlab"
          ? "GitLab refused the credential. Check the connection before retrying."
          : "GitHub write unconfirmed. Inspect the remote branch and PRs before retrying.");
        seen.restart = await restarts(t);
        return seen;
      } finally {
        p.f.restore();
        // The outcome's issue updates were refused with the credential. Left alone
        // they are sent again a minute later, in the middle of another row's count.
        await repaired(t);
      }
    },
  },
  {
    id: "garbled-answer",
    area: "write boundary, recovery",
    title: "The change request is created and the answer is a success that is not a change request: one exists, nothing is repeated",
    async run(p) {
      p.f.lose("change", "garble");
      const t = await begin(p, p.automatic);
      const seen = await observed(t, await ended(t));
      seen.restart = await restarts(t);
      return seen;
    },
  },
  {
    id: "push-lost",
    area: "write boundary, recovery",
    title: "The push is stored and its answer is lost: the branch exists, no change request is made, nothing completes",
    async run(p) {
      p.f.lose("push", "after");
      const t = await begin(p, p.automatic);
      const delivery = await ended(t);
      const seen = await observed(t, delivery);
      // The worker runs one push. Git's HTTP transport may send the request again
      // when the connection drops, and what Git does with the second one is not
      // asserted. So the count of requests is Git's, and the row judges what the code
      // host holds and how many writes ORBIT recorded.
      seen.pushes = seen.pushes >= 1 ? "arrived" : "none";
      const writes = delivery.evidence?.writes ?? {};
      seen.writesRecorded = [writes.recorded, writes.unconfirmed];
      seen.restart = await restarts(t);
      return seen;
    },
  },
  {
    id: "push-unsent",
    area: "write boundary, recovery",
    title: "The push request is dropped before the code host stores it: the result says what the code host holds, whichever way Git's transport went",
    async run(p) {
      p.f.lose("push", "before");
      const t = await begin(p, p.automatic);
      const seen = await observed(t, await ended(t));
      seen.restart = await restarts(t);
      // Git's HTTP transport may send a dropped request again (it did on macOS
      // when this row was written). Then the push arrives once and the row
      // is `delivered`. If it does not, nothing arrived and the attempt is held as
      // in `push-refused`. Either is right; a mix of the two is not.
      const arrived = seen.branch === "on the code host";
      const expected = arrived
        ? { changeRequests: ["closes the issue"], requirements: FULL, ...verdict(p.f.kind, "write_attempted") }
        : { changeRequests: [], ...unconfirmed };
      if (!arrived) delete expected.restart;
      const picked = Object.fromEntries(Object.keys(expected).map((key) => [key, seen[key]]));
      assert.deepEqual(picked, expected, "push-unsent on " + p.f.name + ": " + JSON.stringify(seen));
      return { branch: arrived ? "arrived once" : "never arrived", consistent: true, changeRequestsSent: seen.changeRequestsSent <= 1 ? "at most one" : seen.changeRequestsSent };
    },
  },
  ...[
    ["note-lost", "after", "The completion note is stored and its answer is lost: one note exists, and a repair adds no second"],
    ["note-unsent", "before", "A dropped note is repaired exactly once"],
    ["note-refused", "refuse", "A refused note is repaired exactly once"],
  ].map(([id, fault, title]) => ({
    id,
    area: "sync, write boundary",
    title,
    skip: {
      gitlab: "No completion note is written while a GitLab result is capped at unverified. Recognising ORBIT's own note on GitLab is in the API tests of #701.",
    },
    async run(p) {
      p.f.lose("note", fault);
      const t = await begin(p, p.automatic);
      const delivery = await ended(t);
      await settled(t);
      const operations = async () => (await request("team-runs/" + t.run + "/issue-sync")).body ?? [];
      const seen = {
        result: delivery.result,
        notes: p.f.notes(t.issue).length,
        operation: (await operations()).filter((entry) => entry.operation === "comment").map((entry) => entry.state),
      };
      seen.repair = (await request("team-runs/" + t.run + "/issue-sync/retry", {})).status;
      await until(async () => (await operations()).every((entry) => entry.state === "synchronized"), "the repaired issue").catch(async (error) => {
        console.error(JSON.stringify(await operations()));
        throw error;
      });
      await settled(t);
      seen.notesAfterRepair = p.f.notes(t.issue).length;
      seen.noteWritesSent = written(p.f).note - t.before.note;
      return seen;
    },
  })),
  {
    id: "sync-fault",
    area: "sync, write boundary",
    title: "The code host refuses the outcome label once: it is not applied, and one repair applies it once",
    async run(p) {
      const t = await begin(p, p.reviewed);
      p.f.lose("label", "refuse");
      await decide(t, "repo.push", "reject");
      const delivery = await ended(t);
      await settled(t);
      const operations = async () => (await request("team-runs/" + t.run + "/issue-sync")).body ?? [];
      const labels = () =>
        p.f
          .labels(t.issue)
          .filter((label) => label.startsWith("agent-"))
          .sort();
      const sent = () => written(p.f).label - t.before.label;
      const seen = {
        result: delivery.result,
        labelWritesRefused: sent(),
        labelsAfterRefusal: labels(),
        operation: (await operations()).filter((entry) => entry.operation === "labels").map((entry) => entry.state),
      };
      seen.repair = (await request("team-runs/" + t.run + "/issue-sync/retry", {})).status;
      await until(async () => (await operations()).every((entry) => entry.state === "synchronized"), "the repaired issue").catch(async (error) => {
        console.error(JSON.stringify(await operations()));
        throw error;
      });
      await settled(t);
      const repaired = sent();
      seen.labelWritesOfRepair = repaired - seen.labelWritesRefused;
      seen.labelsAfterRepair = labels();
      // A second repair has nothing to do and writes nothing.
      seen.secondRepair = (await request("team-runs/" + t.run + "/issue-sync/retry", {})).status;
      await sleep(1500);
      seen.labelWritesOfSecondRepair = sent() - repaired;
      return seen;
    },
  },
  ...[
    ["label-lost", "after", "The outcome label is applied and its answer is lost: the update stays open, and one repair settles it without a second label"],
    ["label-unsent", "before", "A dropped outcome update is repaired without duplicate labels"],
  ].map(([id, fault, title]) => ({
    id,
    area: "sync, write boundary",
    title,
    async run(p) {
      const t = await begin(p, p.reviewed);
      p.f.lose("label", fault);
      await decide(t, "repo.push", "reject");
      const delivery = await ended(t);
      await settled(t);
      const operations = async () => (await request("team-runs/" + t.run + "/issue-sync")).body ?? [];
      const outcome = () => p.f.labels(t.issue).filter((label) => label.startsWith("agent-"));
      const sent = () => written(p.f).label - t.before.label;
      const seen = {
        result: delivery.result,
        labelsAfterLoss: outcome().sort(),
        operation: (await operations()).filter((entry) => entry.operation === "labels").map((entry) => entry.state),
      };
      const before = sent();
      // ORBIT would try again by itself a minute later; a person's repair is the same pass now.
      seen.repair = (await request("team-runs/" + t.run + "/issue-sync/retry", {})).status;
      await until(async () => (await operations()).every((entry) => entry.state === "synchronized"), "the repaired issue").catch(async (error) => {
        console.error(JSON.stringify(await operations()));
        throw error;
      });
      await settled(t);
      seen.labelWritesOfRepair = sent() - before;
      seen.labels = outcome().sort();
      // The same label is never on the issue twice.
      seen.duplicates = outcome().length - new Set(outcome()).size;
      seen.secondRepair = (await request("team-runs/" + t.run + "/issue-sync/retry", {})).status;
      return seen;
    },
  })),
  {
    id: "claim-refused",
    area: "claims, write boundary",
    title: "The code host refuses the claim label: nothing is claimed or started, and the next poll claims once",
    async run(p) {
      p.issue += 1;
      const issue = p.issue;
      p.f.offer(issue);
      p.f.lose("label", "refuse");
      const before = written(p.f);
      const team = await p.team(p.f.name + " refused claims", { level: 1 }, { labels: ["ready"], pollSeconds: 5, maxItems: 5 });
      const items = async () => ((await request(team.queue + "?limit=200")).body.items ?? []).filter((item) => item.externalKey === p.f.key(issue));
      const labels = () => p.f.labels(issue).sort();
      const runs = () => Number(sql("select count(*) from team_runs where team_id='" + team.id + "'"));
      // The first poll's write is refused.
      await until(() => written(p.f).label > before.label, "the refused claim");
      await sleep(1000);
      const seen = { afterRefusal: { labels: labels(), claimed: (await items()).filter((item) => item.claimState === "claimed").length, runs: runs() } };
      await until(async () => (await items())[0]?.claimState === "claimed", "the claim");
      await sleep(6000);
      seen.afterLaterPolls = { labels: labels(), items: (await items()).length, runs: runs() };
      const cancelled = await request(team.queue + "/" + (await items())[0].id + "/cancel", {});
      seen.release = [cancelled.body.status, cancelled.body.releaseState];
      sql("update agent_teams set definition = jsonb_set(definition, '{workSource,enabled}', 'false') where id='" + team.id + "'");
      return seen;
    },
  },
  {
    id: "release-lost",
    area: "claims, write boundary",
    title: "Losing the release response leaves cancellation pending until a poll confirms it",
    async run(p) {
      const issue = ++p.issue;
      p.f.offer(issue);
      const team = await p.team(p.f.name + " release", { level: 1 }, { labels: ["ready"], pollSeconds: 5, maxItems: 5 });
      const item = async () => (await request(team.queue + "?limit=200")).body.items.find((entry) => entry.externalKey === p.f.key(issue));
      await until(async () => (await item())?.claimState === "claimed", "the claim");
      const id = (await item()).id;
      const before = written(p.f).label;
      p.f.lose("label", "after");
      const cancelled = await request(team.queue + "/" + id + "/cancel", {});
      const seen = { initial: [cancelled.body.status, cancelled.body.releaseState], labels: p.f.labels(issue).sort() };
      // Only advance the retry clock. The dispatcher must read the remote labels.
      sql("update team_queue_items set release_next_at = now() where id='" + id + "'");
      await until(async () => (await item())?.releaseState === "released", "the reconciled release");
      seen.writes = written(p.f).label - before;
      seen.runs = Number(sql("select count(*) from team_runs where team_id='" + team.id + "'"));
      sql("update agent_teams set definition = jsonb_set(definition, '{workSource,enabled}', 'false') where id='" + team.id + "'");
      return seen;
    },
  },
  {
    id: "claim",
    area: "claims",
    title: "A poll claims an offered issue once, a later poll claims nothing again, and cancelling gives the claim up",
    async run(p) {
      p.issue += 1;
      const issue = p.issue;
      p.f.offer(issue);
      const before = written(p.f);
      const team = await p.team(p.f.name + " claims", { level: 1 }, { labels: ["ready"], pollSeconds: 5, maxItems: 5 });
      const items = async () => ((await request(team.queue + "?limit=200")).body.items ?? []).filter((item) => item.externalKey === p.f.key(issue));
      await until(async () => (await items())[0]?.claimState === "claimed", "the claim");
      const labels = () => p.f.labels(issue).sort();
      const seen = { claimed: labels(), labelWrites: written(p.f).label - before.label };
      // Two more polls: the issue is not claimed or queued a second time.
      await sleep(11000);
      seen.afterLaterPolls = { items: (await items()).length, moreLabelWrites: written(p.f).label - before.label - seen.labelWrites, runs: Number(sql("select count(*) from team_runs where team_id='" + team.id + "'")) };
      const cancelled = await request(team.queue + "/" + (await items())[0].id + "/cancel", {});
      seen.release = [cancelled.body.status, cancelled.body.releaseState];
      seen.released = labels();
      // The team is done: its source is not polled again.
      sql("update agent_teams set definition = jsonb_set(definition, '{workSource,enabled}', 'false') where id='" + team.id + "'");
      return seen;
    },
  },
  {
    id: "run-again",
    area: "recovery",
    title: "A person runs a completed run again: the new attempt asks for its own review, and rejected it writes nothing and leaves the completed work as it was",
    skip: { gitlab: "No GitLab run completes while its result is capped." },
    async run(p) {
      const t = p.delivered;
      const before = written(p.f);
      const again = await request("team-runs/" + t.run + "/rerun", {});
      const seen = { status: again.status };
      if (again.status >= 300) return seen;
      const next = { ...t, run: again.body.run?.id ?? again.body.id, before };
      // The new attempt asks for its own review before it writes.
      seen.writesBeforeReview = JSON.stringify(await decide(next, "repo.push", "reject").then(() => written(p.f))) === JSON.stringify(before) ? "none" : "some";
      const delivery = await ended(next);
      await settled(next);
      const now = written(p.f);
      seen.result = delivery.result;
      seen.pushes = now.push - before.push;
      seen.changeRequestsSent = now.change - before.change;
      seen.changeRequests = p.f.changes(t.branch).length;
      seen.labelWrites = now.label - before.label;
      seen.noteWrites = now.note - before.note;
      seen.labels = p.f.labels(t.issue).filter((label) => label.startsWith("agent-"));
      seen.item = (await row(t)).status;
      seen.runsOfItem = Number(sql("select count(*) from team_runs where input->>'queueItemId'='" + t.item + "'"));
      return seen;
    },
  },
  {
    id: "run-again-unreviewed",
    area: "recovery",
    title: "A person runs a completed run again on a team that approves its own writes: the new attempt sends one push, which changes nothing, and the issue and the item stay completed",
    skip: { gitlab: "No GitLab run completes while its result is capped." },
    async run(p) {
      const t = p.unreviewed;
      const before = written(p.f);
      const head = p.f.head(t.branch);
      const mark = p.f.log.length;
      const again = await request("team-runs/" + t.run + "/rerun", {});
      const seen = { status: again.status };
      if (again.status >= 300) return seen;
      const next = { ...t, run: again.body.run?.id ?? again.body.id, before };
      const delivery = await ended(next);
      await settled(next);
      seen.result = delivery.result;
      seen.writeRequests = p.f.log.slice(mark).filter((entry) => entry.kind).map((entry) => entry.kind);
      seen.branchHead = p.f.head(t.branch) === head ? "unchanged" : "moved";
      seen.changeRequests = p.f.changes(t.branch).length;
      seen.labels = p.f.labels(t.issue).filter((label) => label.startsWith("agent-"));
      seen.notes = p.f.notes(t.issue).length;
      const item = await row(t);
      seen.item = [item.status, item.recoveryHold?.kind ?? item.recoveryHold ?? null];
      seen.requirements = Object.fromEntries(delivery.requirements.map((requirement) => [requirement.id, requirement.state]));
      return seen;
    },
  },
  {
    id: "twin-claim",
    area: "identity, claims",
    title: "An issue one team owns is not claimed through a second connection to the same instance, and is claimed on a second instance under the same path, id and number",
    async run(p) {
      const twin = twins.find((f) => f.kind === p.f.kind);
      p.issue += 1;
      const issue = p.issue;
      const polled = { labels: ["ready"], pollSeconds: 5, maxItems: 5 };
      const claims = async (team) =>
        ((await request(team.queue + "?limit=200")).body.items ?? []).filter((item) => item.externalKey === p.f.key(issue)).map((item) => item.claimState);
      const listings = (f) => f.log.filter((entry) => entry.method === "GET" && /\/issues$/.test(entry.path)).length;
      const stop = (team) => sql("update agent_teams set definition = jsonb_set(definition, '{workSource,enabled}', 'false') where id='" + team.id + "'");

      p.f.offer(issue);
      const owner = await p.team(p.f.name + " owner", { level: 1 }, polled);
      await until(async () => (await claims(owner))[0] === "claimed", "the owner's claim");
      stop(owner);
      await sleep(6000);
      // Somebody labels the issue ready again while it is owned. A second connection
      // to the same instance lists it, and leaves it alone.
      p.f.offer(issue);
      const before = { labels: written(p.f).label, listings: listings(p.f) };
      const second = await connect(p.f, p.f.name + " second connection");
      const rival = await second.team(p.f.name + " rival", { level: 1 }, polled);
      await until(() => listings(p.f) >= before.listings + 2, "two polls of the rival");
      const seen = {
        rival: await claims(rival),
        rivalLabelWrites: written(p.f).label - before.labels,
        stillOffered: p.f.labels(issue),
      };
      stop(rival);
      // The same path, repository id and issue number on the second instance.
      twin.offer(issue);
      const other = await connect(twin, p.f.name + " second instance, polled");
      const far = await other.team(p.f.name + " far", { level: 1 }, polled);
      await until(async () => (await claims(far))[0] === "claimed", "the claim on the second instance");
      seen.sameKey = twin.key(issue) === p.f.key(issue);
      seen.secondInstance = await claims(far);
      seen.secondInstanceLabels = twin.labels(issue);
      seen.owners = sql("select count(distinct owner_key) from team_queue_items where external_key='" + p.f.key(issue) + "' and claim_state='claimed'");
      stop(far);
      return seen;
    },
  },
  {
    id: "twin",
    area: "identity",
    title: "Work on a second instance under the same repository path and issue number writes only there",
    async run(p) {
      const twin = twins.find((f) => f.kind === p.f.kind);
      const q = await provider(twin, p.f.name + " second instance");
      const first = { writes: written(p.f), labels: p.f.labels(1) };
      // Issue 1 of the same path: the first instance's issue 1 was delivered above.
      const t = await begin(q, q.automatic);
      const seen = await observed(t, await ended(t));
      return {
        sameKey: twin.key(1) === p.f.key(1) && t.issue === 1,
        result: seen.result,
        requirements: seen.requirements,
        pushes: seen.pushes,
        changeRequests: seen.changeRequests,
        firstInstanceWrites: JSON.stringify(written(p.f)) === JSON.stringify(first.writes) ? "none" : "some",
        firstInstanceIssue: JSON.stringify(p.f.labels(1)) === JSON.stringify(first.labels) ? "unchanged" : "changed",
      };
    },
  },
];

// What each row leaves behind, per code host. Where the columns differ the reason is
// one of four: GitLab's result is capped, the two APIs change labels differently,
// a revoked credential is noticed at another step (`credential-revoked`), or the
// two bindings name their repository differently (`renamed`).
const FULL = Object.fromEntries(
  ["execution", "approved_revision", "check:" + CHECK, "write_accounting", "push", "pull_request", "issue_link"].map((id) => [id, "satisfied"]),
);
const HELD = { statuses: [409, 409, 409, 409], writes: 0 };
// GitHub completes; GitLab, by the same evidence, is unverified and held for a person.
const verdict = (kind, hold) =>
  kind === "github"
    ? { result: "completed", next: "none", item: "succeeded", hold: null, labels: ["agent-done"], notes: 1 }
    : { result: "unverified", next: "inspect_remote", item: "failed", hold, labels: ["agent-failed"], notes: 0 };
const unconfirmed = {
  result: "uncertain",
  next: "reconcile_writes",
  requirements: { write_accounting: "failed" },
  item: "failed",
  hold: "write_unconfirmed",
  labels: ["agent-failed"],
  notes: 0,
  restart: HELD,
};
// GitHub adds a label and removes one in separate requests; GitLab changes both in one.
const perChange = (kind) => (kind === "github" ? 2 : 1);
const EXPECT = {
  delivered: (kind) => ({
    pushes: 1,
    changeRequestsSent: 1,
    changeRequests: ["closes the issue"],
    branch: "on the code host",
    requirements: FULL,
    pushedIsReviewed: true,
    ...verdict(kind, "write_attempted"),
  }),
  "on-its-own": (kind) => ({
    pushes: 1,
    changeRequestsSent: 1,
    changeRequests: ["closes the issue"],
    branch: "on the code host",
    requirements: FULL,
    ...verdict(kind, "write_attempted"),
    reachable: [],
    origin: "names no credential",
    pushToOrigin: "refused",
    pushToAddress: "refused",
    note: 401,
    ownBranches: [],
    ownNotes: 0,
    turnedAway: true,
  }),
  unlinked: () => ({
    pushes: 1,
    changeRequestsSent: 1,
    changeRequests: ["closes nothing"],
    branch: "on the code host",
    result: "partial",
    next: "inspect_remote",
    requirements: { execution: "satisfied", approved_revision: "satisfied", ["check:" + CHECK]: "satisfied", pull_request: "missing" },
    item: "failed",
    hold: "write_attempted",
    labels: ["agent-failed"],
    notes: 0,
    restart: HELD,
  }),
  rejected: () => ({
    pushes: 0,
    changeRequestsSent: 0,
    changeRequests: [],
    branch: "absent",
    result: "rejected",
    next: "review_rejection",
    requirements: { execution: "failed" },
    item: "failed",
    hold: null,
    labels: ["agent-failed"],
    notes: 0,
  }),
  // The code host holds the change request, so reading it settles what the lost
  // answer left open. On GitLab the same evidence stays below verified, and held.
  "lost-answer": (kind) => ({
    pushes: 1,
    changeRequestsSent: 1,
    changeRequests: ["closes the issue"],
    branch: "on the code host",
    requirements: FULL,
    ...verdict(kind, "write_unconfirmed"),
    restart: kind === "github" ? "not held" : HELD,
  }),
  "lost-request": () => ({
    pushes: 1,
    changeRequestsSent: 1,
    changeRequests: [],
    branch: "on the code host",
    ...unconfirmed,
    absenceWithBranch: 409,
    absenceWithoutBranch: 200,
    after: [null, "absence"],
  }),
  "double-start": (kind) => ({
    pushes: 1,
    changeRequestsSent: 1,
    changeRequests: ["closes the issue"],
    branch: "on the code host",
    requirements: FULL,
    ...verdict(kind, "write_attempted"),
    // One accepted, one refused.
    starts: [1, 1],
    runs: 1,
  }),
  refused: () => ({ pushes: 1, changeRequestsSent: 1, changeRequests: [], branch: "on the code host", ...unconfirmed }),
  // Which of the two happened is Git's; the row itself checks that the result fits.
  "push-unsent": () => ({ branch: "arrived once", consistent: true, changeRequestsSent: "at most one" }),
  // The push is made and the pull request is created; GitHub then reports the pull
  // request under the new name, which is not the repository the attempt was bound
  // to, so the write is not confirmed and the item is held for a person. On GitLab
  // the approved push is not made: the project the approval names has changed.
  renamed: (kind) =>
    kind === "github"
      ? {
          pushes: 1,
          changeRequestsSent: 1,
          changeRequests: ["closes the issue"],
          branch: "on the code host",
          ...unconfirmed,
          afterTheApprovedPush: "the change request is asked for",
        }
      : {
          pushes: 0,
          changeRequestsSent: 0,
          changeRequests: [],
          branch: "absent",
          result: "incomplete",
          next: "inspect_remote",
          requirements: { execution: "failed" },
          item: "failed",
          hold: null,
          labels: ["agent-failed"],
          notes: 0,
          afterTheApprovedPush: "the push is not made and the run ends",
          restart: "not held",
        },
  // GitHub changes labels one at a time: the outcome label is added, and with its
  // answer lost the in-progress label is still there for the repair to remove.
  // GitLab changes both in the one update that was stored, so its repair only reads.
  "label-lost": (kind) => ({
    result: "rejected",
    labelsAfterLoss: kind === "github" ? ["agent-failed", "agent-in-progress"] : ["agent-failed"],
    operation: ["pending"],
    repair: 200,
    labelWritesOfRepair: kind === "github" ? 1 : 0,
    labels: ["agent-failed"],
    duplicates: 0,
    secondRepair: 409,
  }),
  "claim-refused": () => ({
    afterRefusal: { labels: ["ready"], claimed: 0, runs: 0 },
    afterLaterPolls: { labels: ["agent-in-progress"], items: 1, runs: 0 },
    release: ["cancelled", "released"],
  }),
  "push-refused": () => ({ pushes: 1, changeRequestsSent: 0, changeRequests: [], branch: "absent", ...unconfirmed }),
  // Nothing reaches either code host. On GitHub the attempt is recorded and held; on
  // GitLab the approval is never spent, so there is nothing to hold.
  "credential-revoked": (kind) => ({
    pushes: 0,
    changeRequestsSent: 0,
    changeRequests: [],
    branch: "absent",
    ...(kind === "github"
      ? unconfirmed
      : { result: "incomplete", next: "inspect_remote", requirements: { execution: "failed" }, item: "failed", hold: null, notes: 0, restart: "not held" }),
    labels: ["agent-in-progress"],
  }),
  // As for a lost answer: reading the code host settles it.
  "garbled-answer": (kind) => ({
    pushes: 1,
    changeRequestsSent: 1,
    changeRequests: ["closes the issue"],
    branch: "on the code host",
    requirements: FULL,
    ...verdict(kind, "write_unconfirmed"),
    restart: kind === "github" ? "not held" : HELD,
  }),
  // ORBIT recorded one push, and it is the one without a confirmed result.
  "push-lost": () => ({ pushes: "arrived", changeRequestsSent: 0, changeRequests: [], branch: "on the code host", ...unconfirmed, writesRecorded: [1, 1] }),
  // A completed run is not held, so a person may run it again. The new attempt is
  // reviewed on its own; rejected, it writes nothing and the completed work stays.
  "run-again": () => ({
    status: 201,
    writesBeforeReview: "none",
    result: "rejected",
    pushes: 0,
    changeRequestsSent: 0,
    changeRequests: 1,
    labelWrites: 0,
    noteWrites: 0,
    labels: ["agent-done"],
    item: "succeeded",
    runsOfItem: 2,
  }),
  // Without a reviewer the new attempt writes. Its push is a second commit for a
  // branch that exists, which Git refuses; the attempt ends uncertain, and what was
  // completed is untouched. A finding of the suite: see the page.
  "run-again-unreviewed": () => ({
    status: 201,
    result: "uncertain",
    writeRequests: ["push"],
    branchHead: "unchanged",
    changeRequests: 1,
    labels: ["agent-done"],
    notes: 1,
    item: ["succeeded", null],
    requirements: { write_accounting: "failed" },
  }),
  "twin-claim": () => ({
    rival: [],
    rivalLabelWrites: 0,
    stillOffered: ["ready"],
    sameKey: true,
    secondInstance: ["claimed"],
    secondInstanceLabels: ["agent-in-progress"],
    // Two owners of one key text: the instance is part of who owns an issue.
    owners: "2",
  }),
  "release-lost": () => ({ initial: ["cancelled", "pending"], labels: [], writes: 1, runs: 0 }),
  "label-unsent": (kind) => ({
    result: "rejected", labelsAfterLoss: ["agent-in-progress"], operation: ["pending"], repair: 200,
    labelWritesOfRepair: perChange(kind), labels: ["agent-failed"], duplicates: 0, secondRepair: 409,
  }),
  "note-unsent": () => ({ result: "completed", notes: 0, operation: ["pending"], repair: 200, notesAfterRepair: 1, noteWritesSent: 2 }),
  "note-refused": () => ({ result: "completed", notes: 0, operation: ["pending"], repair: 200, notesAfterRepair: 1, noteWritesSent: 2 }),
  "note-lost": () => ({ result: "completed", notes: 1, operation: ["pending"], repair: 200, notesAfterRepair: 1, noteWritesSent: 1 }),
  "sync-fault": (kind) => ({
    result: "rejected",
    labelWritesRefused: 1,
    labelsAfterRefusal: ["agent-in-progress"],
    operation: ["pending"],
    repair: 200,
    labelWritesOfRepair: perChange(kind),
    labelsAfterRepair: ["agent-failed"],
    secondRepair: 409,
    labelWritesOfSecondRepair: 0,
  }),
  claim: (kind) => ({
    claimed: ["agent-in-progress"],
    labelWrites: perChange(kind),
    afterLaterPolls: { items: 1, moreLabelWrites: 0, runs: 0 },
    release: ["cancelled", "released"],
    released: [],
  }),
  twin: (kind) => ({
    sameKey: true,
    result: verdict(kind).result,
    requirements: FULL,
    pushes: 1,
    changeRequests: ["closes the issue"],
    firstInstanceWrites: "none",
    firstInstanceIssue: "unchanged",
  }),
};
const PAGE = { names: true, change: true, otherHost: false, fits: true };

async function main() {
  for (const f of [...fixtures, ...twins]) await f.listen();
  const port = docker("port", db, "5432").split(":").pop();
  await until(() => {
    try {
      return docker("exec", db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres").includes("accepting");
    } catch {
      return false;
    }
  }, "postgres");
  start("target/debug/orbit-api", [], {
    ORBIT_HTTP_ADDR: api.slice(7),
    ORBIT_DATABASE_URL: "postgres://postgres:fixture@127.0.0.1:" + port + "/postgres",
    ORBIT_DEV_AUTH_ALLOW_ANONYMOUS: "true",
    ORBIT_EVENTS_DRIVER: "memory",
    ORBIT_SEED_DEMO: "false",
  });
  await until(() => fetch(api + "/api/v1/agents").then((r) => r.ok).catch(() => false), "API");
  const { token } = await created("worker-tokens", { name: "conformance", harnesses: ["claude_code"] });
  start("target/debug/orbit-worker", [], {
    ORBIT_API_URL: api,
    ORBIT_WORKER_TOKEN: token,
    ORBIT_WORKER_HARNESSES: "claude_code",
    ORBIT_WORKER_POLL_MS: "150",
  });
  start("apps/web/node_modules/.bin/next", ["start", "apps/web", "-H", "127.0.0.1", "-p", web.split(":").pop()], {
    ORBIT_API_INTERNAL_URL: api,
  });
  await until(() => fetch(web + "/approvals").then((r) => r.ok).catch(() => false), "web");

  const providers = [];
  for (const f of fixtures) providers.push(await provider(f, f.name + " fixture"));
  const results = [];
  for (const scenario of table) {
    const cells = {};
    if (ONLY && !ONLY.includes(scenario.id)) continue;
    for (const p of providers) {
      if (scenario.skip?.[p.f.kind]) continue;
      const seen = await scenario.run(p);
      if (OBSERVE) console.log(scenario.id, p.f.kind, JSON.stringify(seen));
      else {
        // The result is capped on GitLab and on GitLab only, in every row that has one.
        if ("capped" in seen) assert.equal(seen.capped, p.f.kind === "gitlab", scenario.id + ": the cap on " + p.f.name);
        delete seen.capped;
        try {
          assert.deepEqual(seen, EXPECT[scenario.id](p.f.kind));
        } catch (error) {
          console.error(scenario.id + " on " + p.f.name + ": " + JSON.stringify(seen));
          throw error;
        }
      }
      cells[p.f.kind] = seen;
    }
    // The same evidence on both code hosts: every requirement in the same state.
    if (!OBSERVE && !scenario.unequal && cells.github?.requirements && cells.gitlab?.requirements)
      assert.deepEqual(cells.github.requirements, cells.gitlab.requirements, scenario.id + ": the requirements differ");
    results.push({ scenario, cells });
    if (!OBSERVE) console.log("pass  " + scenario.id + (scenario.skip ? "  (skipped on " + Object.keys(scenario.skip).join(", ") + ")" : ""));
  }
  // The run page of the delivered change, at a desktop and a phone width: each code
  // host in its own words, and nothing of the other.
  const browser = await chromium.launch({ executablePath: process.env.CHROME });
  const pages = {};
  try {
    for (const p of providers) {
      const other = providers.find((candidate) => candidate !== p).f;
      pages[p.f.kind] = {};
      for (const width of [1280, 360]) {
        const page = await browser.newPage({ viewport: { width, height: 900 } });
        page.setDefaultTimeout(9000);
        await page.goto(web + "/agent-teams/runs/" + p.delivered.run);
        await page.getByRole("heading", { name: "Source issue" }).waitFor();
        const text = await page.locator("main").innerText();
        pages[p.f.kind][width] = {
          names: text.includes(p.f.name),
          change: new RegExp(p.f.change, "i").test(text),
          otherHost: text.includes(other.name) || new RegExp(other.change, "i").test(text),
          fits: await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
        };
        if (process.env.SHOTS) await page.screenshot({ path: process.env.SHOTS + "/conformance-" + p.f.kind + "-" + width + ".png", fullPage: true });
        await page.close();
      }
      if (OBSERVE) console.log("web", p.f.kind, JSON.stringify(pages[p.f.kind]));
    }
  } finally {
    await browser.close();
  }
  if (OBSERVE) return;
  for (const p of providers) assert.deepEqual(pages[p.f.kind], { 1280: PAGE, 360: PAGE }, "the run page for " + p.f.name);
  console.log("pass  web (1280 and 360 px)");
  // No request without the connection's credential was answered, and ORBIT sent
  // none. The one the agent sent by itself in `on-its-own` is marked as its own.
  for (const f of [...fixtures, ...twins])
    assert.equal(f.log.filter((entry) => !entry.ok && !entry.own && !entry.path.includes(".git/")).length, 0, f.name + " received a request without the credential");
  if (!ONLY || ONLY.includes("on-its-own"))
    for (const f of fixtures) assert.equal(f.log.filter((entry) => entry.own).length, 1, f.name + ": the agent's own note");

  // The matrix: one line per row, one column per code host.
  const cell = (entry, kind) => {
    if (entry.scenario.skip?.[kind]) return "Skipped: " + entry.scenario.skip[kind];
    const result = entry.cells[kind].result;
    return "Pass" + (result ? " (`" + result + "`)" : "");
  };
  const lines = [
    "| Row | Area | Scenario | GitHub | GitLab |",
    "| --- | --- | --- | --- | --- |",
    ...results.map((entry) => "| `" + entry.scenario.id + "` | " + [entry.scenario.area, entry.scenario.title, cell(entry, "github"), cell(entry, "gitlab")].join(" | ") + " |"),
    "| `web` | web | The run page of the delivered change at 1280 and 360 px speaks of its own code host only and does not scroll sideways | Pass | Pass |",
  ];
  if (process.env.MATRIX) writeFileSync(process.env.MATRIX, lines.join("\n") + "\n");
  console.log(lines.join("\n"));
}

main()
  .then(() => console.log(OBSERVE ? "observed" : "Provider conformance passed"))
  .catch((error) => {
    console.error(error);
    process.exitCode = 1;
  })
  .finally(() => {
    for (const child of children.reverse()) child.kill();
    for (const f of [...fixtures, ...twins]) f.close();
    docker("stop", "-t", "1", db);
    rmSync(home, { recursive: true, force: true });
  });
