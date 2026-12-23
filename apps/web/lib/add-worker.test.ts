import assert from "node:assert/strict";
import test from "node:test";

import { bootstrapModes, defaultWorkerTarget, freeSetupName, harnessLogin, workerSetupName, setupFor } from "./add-worker.ts";

test("a setup is named after its harness, never after the button", () => {
  assert.equal(workerSetupName("OpenCode", []), "OpenCode worker");
  assert.equal(workerSetupName("OpenCode", ["Pi worker"]), "OpenCode worker");
});

test("a taken name gets the next free number", () => {
  assert.equal(workerSetupName("OpenCode", ["OpenCode worker"]), "OpenCode worker 2");
  assert.equal(workerSetupName("OpenCode", ["opencode WORKER ", "OpenCode worker 2"]), "OpenCode worker 3");
  assert.equal(workerSetupName("OpenCode", ["OpenCode worker", "OpenCode worker 3"]), "OpenCode worker 2");
});

test("a second setup made for a run gets a free name", () => {
  assert.equal(freeSetupName("Auto: pi", ["Pi worker"]), "Auto: pi");
  assert.equal(freeSetupName("Auto: pi", ["Auto: pi", "Auto: pi 2"]), "Auto: pi 3");
});

test("a new worker runs where this installation's workers already run", () => {
  assert.equal(defaultWorkerTarget([], []), "docker");
  assert.equal(
    defaultWorkerTarget(
      [{ live: true, target: "kubernetes" }],
      [
        { target: "docker", enabled: true },
        { target: "docker", enabled: true },
      ],
    ),
    "kubernetes",
  );
  // A stale worker says nothing; the enabled setups do.
  assert.equal(
    defaultWorkerTarget(
      [{ live: false, target: "kubernetes" }],
      [
        { target: "local", enabled: true },
        { target: "kubernetes", enabled: false },
      ],
    ),
    "local",
  );
  assert.equal(defaultWorkerTarget([], [{ target: "kubernetes", enabled: false }]), "kubernetes");
  assert.equal(defaultWorkerTarget([{ live: true, target: "elsewhere" }], []), "docker");
});

test("a new worker runs where the launcher starts workers, whatever the setups say", () => {
  // A Compose installation from before this was known has a seeded setup for Kubernetes.
  const seeded = [{ target: "kubernetes", enabled: true }];
  assert.equal(defaultWorkerTarget([], seeded, "docker"), "docker");
  assert.equal(defaultWorkerTarget([{ live: true, target: "local" }], [], "kubernetes"), "kubernetes");
  // No launcher, or one that does not say: the setups decide.
  assert.equal(defaultWorkerTarget([], seeded, null), "kubernetes");
  assert.equal(defaultWorkerTarget([], seeded, undefined), "kubernetes");
  assert.equal(defaultWorkerTarget([], seeded, "elsewhere"), "kubernetes");
});

test("the commands shown fit the setup's target", () => {
  assert.deepEqual(bootstrapModes("kubernetes"), ["kubernetes"]);
  assert.deepEqual(bootstrapModes("docker"), ["docker", "compose"]);
  assert.deepEqual(bootstrapModes("local"), ["docker", "compose"]);
  assert.deepEqual(bootstrapModes(undefined), ["docker", "compose"]);
});

test("each real harness says what login it needs and where it goes", () => {
  for (const harness of ["opencode", "pi"]) {
    const login = harnessLogin(harness);
    assert.ok(login?.managed && login.own && login.where, harness);
    assert.match(login.where("kubernetes"), /Kubernetes Secret/);
    assert.match(login.where("docker"), /\.env/);
  }
  const claude = harnessLogin("claude_code");
  assert.equal(claude?.managed, undefined);
  assert.match(claude?.own ?? "", /ANTHROPIC_API_KEY/);
  assert.equal(claude?.variableSet, true);
  assert.ok(harnessLogin("mock")?.none);
  assert.equal(harnessLogin("something_new"), undefined);
});

test("a setup that is there already is offered, not one for other agents or places", () => {
  const setup = { harnessKind: "opencode", target: "local", enabled: true, agentScope: "all", agentIds: [] };
  assert.equal(setupFor([setup], "opencode", "local"), setup);
  assert.equal(setupFor([setup], "opencode", "docker"), undefined);
  assert.equal(setupFor([setup], "pi", "local"), undefined);
  assert.equal(setupFor([{ ...setup, enabled: false }], "opencode", "local"), undefined);
  assert.equal(setupFor([{ ...setup, agentScope: "selected", agentIds: ["a"] }], "opencode", "local"), undefined);
});
