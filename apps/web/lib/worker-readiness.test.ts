import assert from "node:assert/strict";
import { test } from "node:test";
import {
  aWorker,
  onlyOnlineHarness,
  workerNextStep,
  agentRunBlockers,
  cancelDialogWords,
  concurrencyRefusal,
  concurrencyRefusalSentence,
  runsInTheWay,
  effectiveHarness,
  harnessWorkerNote,
  installationReadiness,
  liveWorkerCount,
  matchingWorkers,
  missingToolsFor,
  queuedHint,
  reusableWorkerSetup,
  workerTargetFor,
  noWorkerSentence,
  onlineHarnesses,
  proposedDefaultHarness,
  providerNeed,
  rerunWithoutWorkerWords,
  workerCheck,
  workerOnlineSentence,
  workerTakesAgent,
} from "./worker-readiness.ts";

const worker = (harnesses: string[], live = true, target = "local") => ({ live, harnesses, target });
const harness = (kind: string, own: boolean, platform: boolean, status = "available") => ({
  kind,
  enabled: true,
  implementationStatus: status,
  descriptor: { capabilities: { harnessManagedProviders: own, supportsPlatformProviders: platform } },
});
const HARNESSES = [
  harness("mock", false, true),
  harness("opencode", true, true),
  harness("claude_code", true, false),
  harness("generic", false, true, "planned"),
];

test("an unloaded worker list is unknown, never no worker", () => {
  assert.equal(liveWorkerCount(undefined, "mock"), null);
  assert.deepEqual(workerCheck(undefined, "mock"), { state: "unknown" });
  assert.equal(harnessWorkerNote(undefined, "mock"), null);
});

test("only online workers that offer the harness on this placement count", () => {
  const workers = [worker(["mock"]), worker(["mock"], false), worker(["opencode"], true, "docker")];
  assert.equal(liveWorkerCount(workers, "mock"), 1);
  assert.equal(liveWorkerCount(workers, "opencode"), 1);
  assert.equal(liveWorkerCount(workers, "opencode", "auto"), 1);
  assert.equal(liveWorkerCount(workers, "opencode", "local"), 0);
  assert.equal(liveWorkerCount(workers, "pi"), 0);
  assert.deepEqual(onlineHarnesses(workers), ["mock", "opencode"]);
  assert.equal(harnessWorkerNote(workers, "pi"), "No worker online");
  assert.equal(harnessWorkerNote(workers, "mock"), "Worker online");
});

test("the run's harness is the chosen one, then the agent's, then the default", () => {
  assert.equal(effectiveHarness({ chosen: "pi", agentHarness: "mock", defaultHarness: "opencode" }), "pi");
  assert.equal(effectiveHarness({ chosen: "", agentHarness: "mock", defaultHarness: "opencode" }), "mock");
  assert.equal(effectiveHarness({ defaultHarness: "opencode" }), "opencode");
  assert.equal(effectiveHarness({}), null);
  assert.deepEqual(workerCheck([], null), { state: "no_harness" });
});

test("the worker sentences name the harness and who can fix it", () => {
  // No promise that it takes this run: a worker's setup can be limited to other agents.
  assert.equal(workerOnlineSentence("mock", 1), "A Mock worker is online.");
  assert.equal(workerOnlineSentence("opencode", 1), "An OpenCode worker is online.");
  assert.equal(workerOnlineSentence("pi", 2), "2 Pi workers are online.");
  assert.match(noWorkerSentence({ canManageWorkers: false, ask: "an Owner" }), /Ask an Owner to add a worker\.$/);
  assert.ok(!noWorkerSentence({ canManageWorkers: true, ask: "an Owner" }).includes("Ask"));
});

test("a default harness is proposed only for a harness with an online worker, real ones first", () => {
  assert.equal(proposedDefaultHarness([worker(["mock", "opencode"])], HARNESSES), "opencode");
  assert.equal(proposedDefaultHarness([worker(["mock"])], HARNESSES), "mock");
  assert.equal(proposedDefaultHarness([worker(["generic"])], HARNESSES), null);
  assert.equal(proposedDefaultHarness([worker(["opencode"], false)], HARNESSES), null);
  assert.equal(proposedDefaultHarness(undefined, HARNESSES), null);
});

test("whether a model provider is needed comes from the harness capabilities", () => {
  assert.equal(providerNeed("mock", HARNESSES), "none");
  assert.equal(providerNeed("opencode", HARNESSES), "optional");
  assert.equal(providerNeed("claude_code", HARNESSES), "harness_only");
  assert.equal(providerNeed("generic", HARNESSES), "required");
  assert.equal(providerNeed("other", HARNESSES), "unknown");
  assert.equal(providerNeed(null, HARNESSES), "unknown");
});

test("only the concurrency limit is read as one, not the hourly quota", () => {
  const refused = {
    status: 429,
    code: "rate_limited",
    message: "agent already has 1 active execution(s); maxConcurrentExecutions is 1",
  };
  assert.deepEqual(concurrencyRefusal(refused), { active: 1, maximum: 1 });
  assert.equal(concurrencyRefusal({ status: 429, message: "agent execution quota reached (10/hour)" }), null);
  assert.equal(concurrencyRefusal({ ...refused, status: 409 }), null);
  assert.equal(concurrencyRefusal(null), null);
  const sentence = concurrencyRefusalSentence("Triage", { active: 1, maximum: 1 });
  assert.match(sentence, /^Triage runs one execution at a time, and one has not finished yet\./);
  assert.ok(!sentence.includes("maxConcurrentExecutions"));
  assert.match(concurrencyRefusalSentence("Triage", { active: 3, maximum: 3 }), /at most 3 executions at a time, and 3 have not/);
});

test("an agent says what keeps it from running", () => {
  const base = { defaultKnown: true, harnesses: HARNESSES, model: { management: "harness" } };
  // Two harnesses to choose from and none stored: each run has to pick one.
  const none = agentRunBlockers({ ...base, workers: [worker(["mock", "opencode"])] });
  assert.deepEqual(none.blockers.map((b) => b.code), ["no_harness"]);
  assert.equal(none.ready, false);

  const offline = agentRunBlockers({ ...base, defaultHarness: "opencode", workers: [worker(["mock"])] });
  assert.deepEqual(offline.blockers.map((b) => b.code), ["no_worker"]);
  assert.match(offline.blockers[0].title, /^No OpenCode worker is online/);

  const ready = agentRunBlockers({ ...base, agentHarness: "mock", defaultHarness: "opencode", workers: [worker(["mock"])] });
  assert.equal(ready.harness, "mock");
  assert.equal(ready.ready, true);

  // Not loaded yet: nothing is reported missing, and nothing is called ready either.
  const unknown = agentRunBlockers({ ...base, defaultKnown: false, workers: undefined });
  assert.deepEqual(unknown.blockers, []);
  assert.equal(unknown.ready, false);
});

test("a model ORBIT manages needs a provider, a model and a harness that takes it", () => {
  const base = { defaultKnown: true, harnesses: HARNESSES, workers: [worker(["opencode", "claude_code", "mock"])] };
  const missing = agentRunBlockers({ ...base, agentHarness: "opencode", model: { management: "platform" } });
  assert.deepEqual(missing.blockers.map((b) => b.code), ["model_missing"]);
  const refused = agentRunBlockers({
    ...base,
    agentHarness: "claude_code",
    model: { management: "platform", provider: "p", model: "m" },
  });
  assert.deepEqual(refused.blockers.map((b) => b.code), ["model_not_supported"]);
  const set = agentRunBlockers({ ...base, agentHarness: "opencode", model: { management: "platform", provider: "p", model: "m" } });
  assert.equal(set.ready, true);
  // A harness that manages its own model is not missing one.
  assert.equal(agentRunBlockers({ ...base, agentHarness: "opencode", model: { management: "harness" } }).ready, true);
  // The simulating harness calls no model.
  assert.equal(agentRunBlockers({ ...base, agentHarness: "mock", model: { management: "platform" } }).ready, true);
});

const placed = {
  agentCount: 1,
  hasRun: true,
  workers: [worker(["mock", "opencode"])],
  harnesses: HARNESSES,
  defaultHarness: "mock" as string | null,
  defaultKnown: true,
  providerCount: 0,
};

test("a new installation lists worker, model, agent and first run in that order", () => {
  const fresh = installationReadiness({ ...placed, agentCount: 0, hasRun: false, workers: [], defaultHarness: null });
  assert.equal(fresh.complete, false);
  assert.deepEqual(fresh.lines.map((line) => [line.id, line.ok]), [
    ["worker", false],
    ["provider", true],
    ["agent", false],
    ["run", false],
  ]);
  assert.match(fresh.lines[1].text, /Depends on the harness/);
  assert.equal(fresh.lines[1].offer, true);
});

test("the connection line is optional, leaves the demo out and never holds up the checklist", () => {
  const none = installationReadiness({ ...placed, connectionCount: 0 });
  assert.deepEqual(none.lines.map((line) => line.id), ["worker", "provider", "connection", "agent", "run"]);
  const line = none.lines[2];
  assert.deepEqual([line.ok, line.optional, line.offer], [true, true, true]);
  assert.match(line.text, /Only needed when an agent works in GitHub, GitLab or another service/);
  assert.equal(none.complete, true);
  const one = installationReadiness({ ...placed, connectionCount: 1 }).lines[2];
  assert.deepEqual([one.text, one.optional], ["A connection is set up.", undefined]);
  // Not known (the list did not load): no line.
  assert.equal(installationReadiness(placed).lines.some((entry) => entry.id === "connection"), false);
});

test("a simulated run does not promise a model the worker line just denied", () => {
  const demo = installationReadiness({ ...placed, workers: [worker(["mock"])], hasRun: true, realRunDone: false, simulatedRunDone: true });
  assert.match(demo.lines[0].text, /Only simulated runs work now/);
  assert.equal(demo.lines.at(-1)?.text, "A simulated run worked. A run that calls a model is still to come.");
});

test("the default harness is part of the worker line", () => {
  const other = installationReadiness({ ...placed, workers: [worker(["mock"])], defaultHarness: "opencode" });
  assert.equal(other.complete, false);
  assert.match(other.lines[0].text, /default harness is OpenCode and no worker is online for that/);
  const none = installationReadiness({ ...placed, defaultHarness: null });
  assert.equal(none.lines[0].ok, false);
  assert.match(none.lines[0].text, /no default harness is set/);
});

test("the checklist is complete with everything in place, and not without a worker", () => {
  const ready = installationReadiness(placed);
  assert.equal(ready.complete, true);
  const model = ready.lines.find((line) => line.id === "provider");
  assert.equal(model?.optional, true);
  assert.match(model?.text ?? "", /calls no model/);
  assert.equal(installationReadiness({ ...placed, workers: [] }).complete, false);
  assert.equal(installationReadiness({ ...placed, hasRun: false }).complete, false);
});

test("lists that did not load are left out, not shown as missing", () => {
  const partial = installationReadiness({
    agentCount: undefined,
    hasRun: undefined,
    workers: undefined,
    harnesses: undefined,
    defaultHarness: null,
    defaultKnown: false,
    providerCount: undefined,
  });
  assert.deepEqual(partial.lines, []);
  assert.equal(partial.complete, false);
});

test("complete is never claimed on facts that are not known", () => {
  assert.equal(installationReadiness({ ...placed, defaultHarness: null, defaultKnown: false }).complete, false);
  const noWorkers = installationReadiness({ ...placed, workers: undefined });
  assert.equal(noWorkers.complete, false);
  assert.ok(!noWorkers.lines.some((line) => line.id === "worker"));
});

test("cancelling a waiting run does not offer to keep it running", () => {
  const waiting = cancelDialogWords("queued");
  assert.equal(waiting.title, "Cancel this waiting run?");
  assert.equal(waiting.confirmLabel, "Cancel run");
  assert.equal(waiting.cancelLabel, "Leave it waiting");
  assert.equal(cancelDialogWords("running").cancelLabel, "Keep running");
  assert.equal(cancelDialogWords("running", "2026-01-01T00:00:00Z").cancelLabel, "Keep running");
  // Picked up by a worker but not started: still waiting.
  const pickedUp = cancelDialogWords("dispatched", null);
  assert.equal(pickedUp.title, "Cancel this waiting run?");
  assert.equal(pickedUp.cancelLabel, "Leave it waiting");
  assert.equal(cancelDialogWords("dispatched").cancelLabel, "Leave it waiting");
  assert.equal(cancelDialogWords("dispatched", "2026-01-01T00:00:00Z").cancelLabel, "Keep running");
});

test("a worker is started where the run is placed", () => {
  assert.equal(workerTargetFor("kubernetes"), "kubernetes");
  assert.equal(workerTargetFor("docker"), "docker");
  assert.equal(workerTargetFor("local"), "local");
  assert.equal(workerTargetFor("auto"), "local");
  assert.equal(workerTargetFor(null), "local");
});

test("a run placed anywhere gets its worker where the launcher starts workers", () => {
  assert.equal(workerTargetFor("auto", "kubernetes"), "kubernetes");
  assert.equal(workerTargetFor(null, "docker"), "docker");
  // The run's own placement counts first, and an installation that does not say changes nothing.
  assert.equal(workerTargetFor("local", "kubernetes"), "local");
  assert.equal(workerTargetFor("docker", "kubernetes"), "docker");
  assert.equal(workerTargetFor("auto", null), "local");
});

test("a worker setup is reused only when it can take the run", () => {
  const setup = (id: string, extra: Record<string, unknown> = {}) => ({
    id,
    harnessKind: "mock",
    enabled: true,
    target: "local",
    agentScope: "all",
    agentIds: [] as string[],
    ...extra,
  });
  const run = { harness: "mock", agentId: "a1" };
  assert.equal(reusableWorkerSetup([setup("p1")], run)?.id, "p1");
  assert.equal(reusableWorkerSetup([setup("p1", { enabled: false })], run), undefined);
  assert.equal(reusableWorkerSetup([setup("p1", { harnessKind: "pi" })], run), undefined);
  assert.equal(reusableWorkerSetup([setup("p1", { agentScope: "selected", agentIds: ["a2"] })], run), undefined);
  assert.equal(reusableWorkerSetup([setup("p1", { agentScope: "selected", agentIds: ["a1"] })], run)?.id, "p1");
  // A run pinned to Kubernetes is not served by a local setup; the matching one is taken.
  const pinned = { ...run, placement: "kubernetes" };
  assert.equal(reusableWorkerSetup([setup("p1")], pinned), undefined);
  assert.equal(reusableWorkerSetup([setup("p1"), setup("p2", { target: "kubernetes" })], pinned)?.id, "p2");
  // A run placed anywhere takes any enabled setup, whatever its target.
  assert.equal(reusableWorkerSetup([setup("p1", { target: "docker" })], { ...run, placement: "auto" })?.id, "p1");
  assert.equal(reusableWorkerSetup([setup("p1", { target: "docker" })], run)?.id, "p1");
});

test("a setup the launcher cannot start is passed over for a run placed anywhere", () => {
  const at = (target: string) => ({ id: target, harnessKind: "mock", enabled: true, target, agentScope: "all", agentIds: [] });
  const all = [at("local"), at("docker"), at("kubernetes")];
  const run = { harness: "mock", agentId: "a1", placement: "auto" };
  assert.equal(reusableWorkerSetup(all, { ...run, launcherTarget: "kubernetes" })?.id, "kubernetes");
  assert.equal(reusableWorkerSetup([at("local"), at("docker")], { ...run, launcherTarget: "kubernetes" }), undefined);
  // The Docker launcher starts "this machine" setups as containers too.
  assert.equal(reusableWorkerSetup(all, { ...run, launcherTarget: "docker" })?.id, "local");
  assert.equal(reusableWorkerSetup([at("kubernetes")], { ...run, launcherTarget: "docker" }), undefined);
  // Without the installation's word, and for a run with a place of its own, nothing changes.
  assert.equal(reusableWorkerSetup(all, { ...run, launcherTarget: null })?.id, "local");
  assert.equal(reusableWorkerSetup(all, { ...run, placement: "docker", launcherTarget: "kubernetes" })?.id, "docker");
});

test("running again without a worker asks first", () => {
  const words = rerunWithoutWorkerWords("pi", { canManageWorkers: false, ask: "an Owner" });
  assert.equal(words.title, "No Pi worker is online. Run it anyway?");
  assert.match(words.description, /waits in Queued/);
});

// The rule the API claims with: `claim` in crates/orbit-api/src/handlers/worker_api.rs.
const setup = (id: string, agentScope: string, agentIds: string[] = [], enabled = true) => ({
  id,
  harnessKind: "mock",
  enabled,
  target: "local",
  agentScope,
  agentIds,
});
const fromSetup = (profileId: string | null, agentScope = "selected") => ({ ...worker(["mock"]), profileId, agentScope });

test("a worker from a setup for all agents counts for any agent", () => {
  const scope = { agentId: "a1", setups: [setup("p1", "all")] };
  assert.equal(liveWorkerCount([fromSetup("p1", "all")], "mock", "auto", scope), 1);
  assert.deepEqual(workerCheck([fromSetup("p1", "all")], "mock", "auto", scope), { state: "online", harness: "mock", count: 1 });
  // Also when this person cannot read the setup: the worker says it itself.
  assert.equal(liveWorkerCount([fromSetup(null, "all")], "mock", "auto", { agentId: "a1", setups: undefined }), 1);
});

test("a worker from a setup limited to this agent counts", () => {
  const scope = { agentId: "a1", setups: [setup("p1", "selected", ["a1", "a2"])] };
  assert.equal(liveWorkerCount([fromSetup("p1")], "mock", "auto", scope), 1);
  assert.equal(harnessWorkerNote([fromSetup("p1")], "mock", "auto", scope), "Worker online");
});

test("a worker from a setup limited to other agents does not count", () => {
  const setups = [setup("p1", "selected", ["a2"]), setup("p2", "selected", [])];
  const scope = { agentId: "a1", setups };
  assert.equal(liveWorkerCount([fromSetup("p1"), fromSetup("p2")], "mock", "auto", scope), 0);
  assert.deepEqual(workerCheck([fromSetup("p1")], "mock", "auto", scope), { state: "offline", harness: "mock" });
  // The agent page then says what is missing instead of "ready".
  const state = agentRunBlockers({
    agentHarness: "mock",
    defaultKnown: true,
    workers: [fromSetup("p1")],
    harnesses: HARNESSES,
    scope,
  });
  assert.equal(state.ready, false);
  assert.deepEqual(state.blockers.map((blocker) => blocker.code), ["no_worker"]);
});

test("a worker from a disabled setup takes nothing", () => {
  assert.equal(workerTakesAgent(fromSetup("p1", "none"), "a1", [setup("p1", "all", [], false)]), false);
  assert.equal(workerTakesAgent(fromSetup(null, "none"), "a1", undefined), false);
});

test("a worker whose setup cannot be read gives not known, never online or offline", () => {
  // The setups are still loading or could not be read.
  assert.equal(liveWorkerCount([fromSetup("p1")], "mock", "auto", { agentId: "a1", setups: undefined }), null);
  // The setup is not in the list this person can read.
  const scope = { agentId: "a1", setups: [setup("p2", "all")] };
  assert.equal(liveWorkerCount([fromSetup("p1")], "mock", "auto", scope), null);
  assert.deepEqual(workerCheck([fromSetup("p1")], "mock", "auto", scope), { state: "unknown" });
  assert.equal(harnessWorkerNote([fromSetup("p1")], "mock", "auto", scope), null);
  // The API hid which setup a limited worker has, or says nothing about its agents.
  assert.equal(liveWorkerCount([fromSetup(null)], "mock", "auto", scope), null);
  assert.equal(liveWorkerCount([worker(["mock"])], "mock", "auto", scope), null);
  const state = agentRunBlockers({
    agentHarness: "mock",
    defaultKnown: true,
    workers: [fromSetup("p1")],
    harnesses: HARNESSES,
    scope,
  });
  assert.equal(state.ready, false);
  assert.deepEqual(state.blockers, []);
});

test("one worker known to take the agent is enough beside unknown ones", () => {
  const scope = { agentId: "a1", setups: [setup("p2", "all"), setup("p3", "selected", ["a2"])] };
  assert.equal(liveWorkerCount([fromSetup("p1"), fromSetup("p2", "all"), fromSetup("p3")], "mock", "auto", scope), 1);
});

test("a worker without a setup takes every agent, as the API claims for it", () => {
  const own = fromSetup(null, "all");
  assert.equal(workerTakesAgent(own, "a1", undefined), true);
  assert.equal(liveWorkerCount([own], "mock", "auto", { agentId: "a1", setups: undefined }), 1);
  assert.equal(liveWorkerCount([own], "mock", "auto", { agentId: "a1", setups: [setup("p1", "selected", ["a2"])] }), 1);
});

test("without an agent every worker that offers the harness counts, as for a team", () => {
  const scope = { agentId: null, setups: [setup("p1", "selected", ["a2"])] };
  assert.equal(liveWorkerCount([fromSetup("p1")], "mock", "auto", scope), 1);
  assert.equal(liveWorkerCount([fromSetup("p1")], "mock", "auto"), 1);
  // Harness and placement are still checked before the setup is.
  assert.equal(liveWorkerCount([fromSetup("p1")], "opencode", "auto", { agentId: "a1", setups: undefined }), 0);
});

test("a run a worker has is named as in the way before one that waits", () => {
  const runs = [{ id: "a", status: "queued" }, { id: "b", status: "running" }, { id: "c", status: "queued" }];
  assert.deepEqual(runsInTheWay(runs, { active: 1, maximum: 1 }).map((run) => run.id), ["b"]);
  assert.deepEqual(runsInTheWay(runs, { active: 2, maximum: 2 }).map((run) => run.id), ["b", "a"]);
  // At the limit on waiting runs, only those are worth cancelling.
  const waiting = concurrencyRefusal({
    status: 429,
    message: "10 executions of this agent are already waiting and no online worker can take them. Start a worker for them or cancel some, then try again.",
  });
  assert.deepEqual(waiting, { active: 10, maximum: 10, waiting: true });
  assert.deepEqual(runsInTheWay(runs, waiting!).map((run) => run.id), ["a", "c"]);
  assert.match(concurrencyRefusalSentence("Triage", waiting!), /^10 runs of Triage already wait/);
});

test("a simulated run does not finish the setup steps; they lead to a real harness", () => {
  const demo = installationReadiness({
    ...placed,
    workers: [worker(["mock"])],
    realRunDone: false,
    simulatedRunDone: true,
  });
  assert.equal(demo.complete, false);
  const text = (id: string) => demo.lines.find((line) => line.id === id)?.text ?? "";
  assert.match(text("worker"), /Only simulated runs work now/);
  assert.match(text("run"), /A simulated run worked/);
  // The setup that exists decides the model line, also before its worker is online.
  const planned = installationReadiness({
    ...placed,
    workers: [worker(["mock"])],
    setupHarnesses: ["mock", "claude_code"],
    realRunDone: false,
  });
  assert.match(planned.lines[0].text, /is set up, but its worker is not online/);
  assert.match(planned.lines[1].text, /uses its own account on the worker/);
  // A real worker is online, but Mock is still the default.
  const almost = installationReadiness({ ...placed, realRunDone: false });
  assert.equal(almost.lines[0].ok, false);
  assert.match(almost.lines[0].text, /only simulates runs/);
});

test("a finished real run completes the steps, also with Mock as the default", () => {
  assert.equal(installationReadiness({ ...placed, realRunDone: true }).complete, true);
  const queued = installationReadiness({ ...placed, defaultHarness: "opencode", realRunDone: false });
  assert.equal(queued.complete, false);
  assert.match(queued.lines.at(-1)?.text ?? "", /no run has succeeded yet/);
});

test("the only harness that can run now is picked; with two, or none, the person is asked", () => {
  assert.equal(onlyOnlineHarness([worker(["opencode"])], HARNESSES), "opencode");
  assert.equal(onlyOnlineHarness([worker(["opencode", "mock"])], HARNESSES), null);
  assert.equal(onlyOnlineHarness([worker(["generic"])], HARNESSES), null);
  assert.equal(onlyOnlineHarness([], HARNESSES), null);
  assert.equal(onlyOnlineHarness(undefined, HARNESSES), null);
  // Placed elsewhere, it cannot take the run.
  assert.equal(onlyOnlineHarness([worker(["opencode"])], HARNESSES, "docker"), null);
  // Nobody is there to pick one for a schedule.
  const base = { defaultKnown: true, harnesses: HARNESSES, workers: [worker(["opencode"])] };
  assert.equal(agentRunBlockers(base).ready, true);
  assert.deepEqual(agentRunBlockers({ ...base, scheduled: true }).blockers.map((b) => b.code), ["no_harness"]);
});

test("without a launcher the next step is the command of a setup that exists, else a new worker", () => {
  const setup = { id: "s1", harnessKind: "opencode", enabled: true, target: "local", agentScope: "all", agentIds: [] };
  assert.equal(workerNextStep({ launcher: true, setups: [setup], harness: "opencode" }).href, "/workers");
  assert.equal(workerNextStep({ launcher: undefined, setups: [setup], harness: "opencode" }).href, "/workers");
  assert.equal(workerNextStep({ launcher: false, setups: [setup], harness: "opencode" }).href, "/workers?command=s1");
  assert.equal(workerNextStep({ launcher: false, setups: [setup], harness: "pi" }).href, "/workers?add=1&harness=pi");
  const limited = { ...setup, agentScope: "selected", agentIds: ["a1"] };
  assert.equal(workerNextStep({ launcher: false, setups: [limited], harness: "opencode", agentId: "a2" }).label, "Add a worker");
  assert.equal(aWorker("OpenCode"), "an OpenCode worker");
  assert.equal(aWorker("Pi"), "a Pi worker");
});

test("a queued run says busy only when every matching worker is known to be full", () => {
  const role = { canManageWorkers: true, roleKnown: true, ask: "an Admin" };
  const seen = (seconds: number, more: object = {}) => ({
    ...worker(["opencode"]),
    lastHeartbeatAt: new Date(Date.now() - seconds * 1000).toISOString(),
    ...more,
  });
  const run = { harnessKind: "opencode", placement: "auto", requiredTools: [] };
  const hint = (workers: ReturnType<typeof seen>[]) => queuedHint(run, workers, false, role);

  assert.equal(hint([seen(40, { freeSlots: 2 })]), "It needs an OpenCode worker. 1 matching worker was last seen 40 seconds ago.");
  // An older worker does not report its limit: not known to be busy.
  assert.match(hint([seen(40)]), /was last seen 40 seconds ago/);
  assert.match(hint([seen(40, { freeSlots: null })]), /was last seen 40 seconds ago/);
  assert.match(hint([seen(5, { freeSlots: 0 })]), /1 matching worker is online and busy/);
  assert.match(hint([seen(5, { freeSlots: 0 }), seen(9, { freeSlots: 0 })]), /2 matching workers are online and busy/);
  // One with room is enough, and only that one is told about.
  assert.match(hint([seen(5, { freeSlots: 0 }), seen(40, { freeSlots: 1 })]), /1 matching worker was last seen 40 seconds ago/);
  assert.match(hint([seen(50, { freeSlots: 1 }), seen(20, { freeSlots: 1 })]), /2 matching workers are online, the latest last seen 20 seconds ago/);

  assert.match(hint([]), /No workers are online/);
  assert.match(hint([seen(90, { live: false, freeSlots: 0 })]), /No workers are online/);
  assert.match(hint([seen(5, { harnesses: ["mock"], freeSlots: 1 })]), /The one worker that is online cannot run it \(local: Mock\)/);
  assert.equal(queuedHint(run, [], true, role), "It needs an OpenCode worker. Checking which workers are online.");
});

test("a queued run names the tools no matching worker has", () => {
  const role = { canManageWorkers: false, roleKnown: true, ask: "an Admin" };
  const run = { harnessKind: "opencode", placement: "local", requiredTools: ["helm"] };
  const workers = [{ ...worker(["opencode"]), lastHeartbeatAt: new Date().toISOString(), tools: [{ slug: "jq" }] }];
  assert.deepEqual(missingToolsFor(run, workers), ["helm"]);
  assert.match(queuedHint(run, workers, false, role), /worker lacks helm\. Ask an Admin to add it/);
  assert.equal(missingToolsFor({ ...run, placement: "docker" }, workers), null);
});

test("a queued run does not count a worker whose setup leaves its agent out", () => {
  const role = { canManageWorkers: true, roleKnown: true, ask: "an Admin" };
  const run = { harnessKind: "opencode", placement: "auto", agentId: "a1" };
  const online = (more: object) => ({
    ...worker(["opencode"]),
    lastHeartbeatAt: new Date().toISOString(),
    freeSlots: 1,
    ...more,
  });
  const none = online({ agentScope: "none" });
  const picky = online({ agentScope: "selected", profileId: "s1" });
  const setups = [{ id: "s1", harnessKind: "opencode", enabled: true, target: "local", agentScope: "selected", agentIds: ["a2"] }];

  assert.deepEqual(matchingWorkers(run, [none, picky], setups), []);
  assert.equal(
    queuedHint(run, [none], false, role, setups),
    "It needs an OpenCode worker. The online OpenCode worker does not take runs of this agent. Check its worker setup, or add another worker.",
  );
  assert.equal(
    queuedHint(run, [none, picky], false, { ...role, canManageWorkers: false }, setups),
    "It needs an OpenCode worker. None of the 2 online OpenCode workers takes runs of this agent. Ask an Admin to check the worker setups.",
  );
  // A setup this person cannot read, or no word about the scope: not known, so still counted.
  assert.equal(matchingWorkers(run, [picky], undefined).length, 1);
  assert.equal(matchingWorkers(run, [online({})], setups).length, 1);
  assert.equal(matchingWorkers({ ...run, agentId: "a2" }, [picky], setups).length, 1);
});
