import assert from "node:assert/strict";
import { test } from "node:test";

import {
  brokerOnlyHosts,
  decisionView,
  findingLabel,
  guaranteeLabel,
  guaranteeWait,
  permissionView,
  problemText,
  profileLabel,
  readinessState,
  workerReason,
  type ProviderReadiness,
  type WorkerReadiness,
} from "./readiness.ts";

const view: ProviderReadiness = {
  codeHost: "gitlab",
  host: "https://gitlab.example",
  hostConfigured: true,
  target: "group/app",
  scope: [],
  profile: "supervised_change",
  verifiable: true,
  missingGuarantees: [],
  permission: { status: "sufficient", detail: "" },
  capabilities: [],
  checks: [],
  workers: [],
  problems: [],
  ready: true,
};

const worker: WorkerReadiness = {
  workerId: "w",
  live: true,
  eligible: false,
  missingGuarantees: [],
  declaration: "current",
  missingTools: [],
  isolation: [],
  profileHandsOutToken: false,
};

const current = {
  version: 2,
  codeHosts: {
    github: ["check_receipts", "exact_review", "write_receipts", "broker_only_writes"],
    gitlab: ["check_receipts", "exact_review", "write_receipts"],
  },
};

test("ready is said only of work that can start and be verified", () => {
  assert.equal(readinessState(view).label, "Ready");
  assert.equal(readinessState(view).tone, "success");
  const unverifiable = readinessState({ ...view, verifiable: false });
  assert.equal(unverifiable.label, "Starts, not verified");
  assert.notEqual(unverifiable.tone, "success");
  assert.match(unverifiable.summary, /below verified/);
  const unbound = readinessState({ ...view, profile: null, verifiable: false });
  assert.equal(unbound.label, "Not verified");
  assert.match(unbound.summary, /any worker/);
  const blocked = readinessState({
    ...view,
    ready: false,
    problems: [
      { code: "no_worker", blocking: true, message: "" },
      { code: "public_host", blocking: false, message: "" },
    ],
  });
  assert.equal(blocked.label, "Setup needed");
  assert.match(blocked.summary, /^One thing keeps GitLab work from starting/);
  // A viewer who may not see the connection is not told the work is ready.
  const hidden = readinessState({
    ...view,
    problems: [{ code: "connection_hidden", blocking: false, message: "" }],
  });
  assert.equal(hidden.label, "Partly checked");
  assert.notEqual(hidden.tone, "success");
});

test("profiles, permissions and decisions have words, and unknown values stay visible", () => {
  assert.match(profileLabel("issue_read")!.detail, /reads only/);
  assert.match(profileLabel("supervised_change")!.detail, /broker/);
  assert.equal(profileLabel(null), null);
  for (const status of ["sufficient", "insufficient", "refused", "unreadable", "unknown", "not_checked"]) {
    assert.ok(permissionView(status).label, status);
  }
  assert.equal(permissionView("sufficient").tone, "success");
  // A status this build does not know is never shown as sufficient.
  assert.equal(permissionView("something_new").label, "Unknown");
  assert.equal(decisionView("deny").label, "Denied");
  assert.equal(decisionView("require_approval").tone, "warning");
  assert.equal(decisionView("other").label, "other");
  assert.match(guaranteeLabel("broker_only_writes"), /no code-host credential/);
  assert.equal(guaranteeLabel("something_new"), "something new");
});

test("a worker that may not take the work says why and what to change", () => {
  assert.equal(workerReason({ ...worker, eligible: true }, "github"), "");
  assert.equal(
    workerReason({ ...worker, notServed: "does not run the opencode harness" }, "github"),
    "It does not run the opencode harness.",
  );
  assert.match(workerReason({ ...worker, profileHandsOutToken: true }, "gitlab"), /gives the agent a GitLab token/);
  // The API names no setup, and so no cause in it, to somebody who may not see that setup.
  assert.match(
    workerReason({ ...worker, profile: null, missingGuarantees: ["broker_only_writes"] }, "gitlab"),
    /who manages its setup/,
  );
  const found = workerReason(
    {
      ...worker,
      missingGuarantees: ["broker_only_writes"],
      isolation: [
        { kind: "netrc", codeHosts: ["github"], location: "~/.netrc" },
        { kind: "ssh_key", codeHosts: ["github"], location: "~/.ssh/id_ed25519" },
      ],
    },
    "github",
  );
  assert.match(found, /a netrc file \(~\/\.netrc\) and an SSH key \(~\/\.ssh\/id_ed25519\)/);
  assert.match(found, /home directory without it/);
  assert.match(
    workerReason({ ...worker, missingGuarantees: ["broker_only_writes"] }, "github"),
    /does not declare no code-host credential within the agent's reach\. Upgrade/,
  );
  assert.match(
    workerReason(
      { ...worker, missingGuarantees: ["check_receipts", "exact_review", "write_receipts", "broker_only_writes"] },
      "github",
    ),
    /declares none of what this work needs/,
  );
  // A worker that keeps harness instances says that, not that it found a credential.
  const instances = workerReason(
    {
      ...worker,
      missingGuarantees: ["broker_only_writes"],
      isolation: [{ kind: "harness_instances", codeHosts: ["github", "gitlab"], location: "ORBIT_WORKER_INSTANCES" }],
    },
    "github",
  );
  assert.match(instances, /keeps long-running harness instances/);
  assert.doesNotMatch(instances, /It found/);
  // #703: a worker of the declaration version before is told to be replaced, not that
  // it declares nothing.
  const outdated = workerReason(
    { ...worker, declaration: "older", missingGuarantees: ["check_receipts", "exact_review", "write_receipts", "broker_only_writes"] },
    "github",
  );
  assert.match(outdated, /built before this ORBIT version/);
  assert.match(outdated, /Replace it with a worker of this version/);
  assert.doesNotMatch(outdated, /declares none/);
  assert.match(workerReason({ ...worker, declaration: "newer", missingGuarantees: ["broker_only_writes"] }, "github"), /Upgrade the API first/);
  // #703: a keychain in reach is named as what it is, with where the worker found it.
  const keychain = workerReason(
    {
      ...worker,
      missingGuarantees: ["broker_only_writes"],
      isolation: [{ kind: "os_keychain", codeHosts: ["github", "gitlab"], location: "the macOS login keychain of the worker's home" }],
    },
    "gitlab",
  );
  assert.match(keychain, /an operating system keychain/);
  const stale = workerReason({ ...worker, live: false, missingTools: ["cargo", "node"] }, "github");
  assert.match(stale, /It is offline/);
  assert.match(stale, /lacks cargo and node/);
  assert.equal(findingLabel({ kind: "new_kind", codeHosts: [], location: "X" }), "new_kind (X)");
});

test("problems are shown without internal names where the card has the detail", () => {
  const waiting = { code: "no_worker", blocking: true, message: "w does not guarantee broker_only_writes." };
  assert.doesNotMatch(problemText(waiting, { ...view, workers: [worker] }), /broker_only_writes/);
  assert.match(problemText(waiting, { ...view, workers: [worker] }), /Each worker below/);
  // With nobody online the API's sentence stands.
  // Without a completion policy the page lists no workers, so the message carries the reason.
  assert.equal(problemText(waiting, { ...view, profile: null, workers: [worker] }), waiting.message);
  const own = { code: "no_worker", blocking: false, message: "ORBIT starts a worker for each step." };
  assert.equal(problemText(own, { ...view, workers: [worker] }), own.message);

  const nobody = { code: "no_worker", blocking: true, message: "No worker is online. Launch one from Workers." };
  assert.equal(problemText(nobody, view), nobody.message);
  assert.equal(problemText(nobody, { ...view, workers: [{ ...worker, live: false }] }), nobody.message);
  const short = { code: "adapter_guarantees", blocking: false, message: "does not yet guarantee frozen_policy" };
  const owed = [
    { guarantee: "frozen_policy", owedBy: "adapter" },
    { guarantee: "stable_identity", owedBy: "adapter" },
    { guarantee: "broker_only_writes", owedBy: "worker" },
  ];
  const text = problemText(short, { ...view, missingGuarantees: owed });
  assert.match(text, /2 things a verified GitLab result needs/);
  assert.doesNotMatch(text, /frozen_policy/);
  assert.equal(problemText({ code: "permission", message: "As sent." }, view), "As sent.");
});

test("a worker's declaration is read per code host", () => {
  assert.deepEqual(brokerOnlyHosts({ live: true, guarantees: current }), ["github"]);
  assert.deepEqual(brokerOnlyHosts({ live: true }), []);
  // #703: the version before (no keychain test) and a version this build does not know.
  assert.deepEqual(brokerOnlyHosts({ live: true, guarantees: { ...current, version: 1 } }), []);
  assert.deepEqual(brokerOnlyHosts({ live: true, guarantees: { ...current, version: 3 } }), []);
  assert.deepEqual(brokerOnlyHosts({ live: true, guarantees: { version: 2, codeHosts: { github: "all" } } }), []);
});

test("a queued run under a policy says what it waits for", () => {
  assert.equal(guaranteeWait([], [{ live: true }]), null);
  assert.equal(guaranteeWait(undefined, []), null);
  // What the control plane owes itself is not something a worker is waited for.
  assert.equal(guaranteeWait(["control-plane:narrows-work-contract"], [{ live: true }]), null);
  assert.equal(guaranteeWait(["control-plane:narrows-work-contract"], []), null);
  const required = ["github:write_receipts", "github:broker_only_writes"];
  // Nobody online: the general hint about workers covers it.
  assert.equal(guaranteeWait(required, [{ live: false, guarantees: current }])!.waiting, null);
  assert.equal(guaranteeWait(required, [{ live: true, guarantees: current }])!.waiting, null);
  const waiting = guaranteeWait(required, [{ live: true }, { live: false, guarantees: current }])!;
  assert.match(waiting.need, /keeps GitHub credentials out of the agent's reach/);
  assert.match(waiting.waiting!, /No online worker declares that/);
  // #703, during an upgrade: every declaring worker online is of the version before.
  const older = guaranteeWait(required, [{ live: true, guarantees: { ...current, version: 1 } }, { live: true }])!;
  assert.match(older.waiting!, /built before this ORBIT version/);
  assert.match(older.waiting!, /waits until a worker of this version is online/);
  // One current worker online ends the wait.
  assert.equal(
    guaranteeWait(required, [{ live: true, guarantees: { ...current, version: 1 } }, { live: true, guarantees: current }])!.waiting,
    null,
  );
  const newer = guaranteeWait(required, [{ live: true, guarantees: { ...current, version: 3 } }])!;
  assert.match(newer.waiting!, /Upgrade the API first/);
  // The same worker does not cover GitLab work.
  const gitlab = guaranteeWait(["gitlab:broker_only_writes"], [{ live: true, guarantees: current }])!;
  assert.match(gitlab.waiting!, /no GitLab token/);
});

test("a run that stores its evidence waits for a worker that can, and names no code host", () => {
  const required = ["control-plane:narrows-work-contract", "worker:stores-evidence"];
  const before = { version: 2, codeHosts: { github: ["broker_only_writes"] } };
  const able = { ...before, serves: ["stores-evidence"] };
  const waiting = guaranteeWait(required, [{ live: true, guarantees: before }, { live: false, guarantees: able }])!;
  assert.match(waiting.need, /requires a stored artifact/);
  assert.doesNotMatch(waiting.need, /credentials|completion policy/);
  assert.match(waiting.waiting!, /Replace the workers/);
  assert.equal(guaranteeWait(required, [{ live: true, guarantees: able }])!.waiting, null);
  // Nobody online: the general hint about workers covers it.
  assert.equal(guaranteeWait(required, [])!.waiting, null);
  // Both asked: one worker has to cover both.
  const both = [...required, "github:broker_only_writes"];
  assert.equal(guaranteeWait(both, [{ live: true, guarantees: able }])!.waiting, null);
  assert.match(
    guaranteeWait(both, [{ live: true, guarantees: before }, { live: true, guarantees: { ...able, codeHosts: {} } }])!.waiting!,
    /No online worker declares that/,
  );
});
