import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { canRestartRuntime, RUNTIME_PHASES, runtimePhase, runtimeReason, runtimeTone } from "./runtime-phase.ts";

const RUST = readFileSync(new URL("../../../crates/orbit-domain/src/runtime.rs", import.meta.url), "utf8");

test("the phases are the ones the API can send", () => {
  const arms = [...RUST.matchAll(/Self::\w+ => "([a-z]+)"/g)].map((match) => match[1]);
  assert.ok(arms.length > 0, "RuntimePhase::as_str not found in runtime.rs");
  assert.deepEqual([...RUNTIME_PHASES].sort(), [...new Set(arms)].sort());
});

test("the phase is shown, and the status when there is none", () => {
  assert.equal(runtimePhase({ status: "running", phase: "degraded" }), "degraded");
  assert.equal(runtimePhase({ status: "running", phase: "starting" }), "starting");
  // An API from before the phase existed, or a value this page does not know.
  assert.equal(runtimePhase({ status: "stopping" }), "stopping");
  assert.equal(runtimePhase({ status: "running", phase: "something-new" }), "running");
  assert.equal(runtimePhase({ status: "failed", phase: null }), "stopped");
});

test("trouble and a pending stop are warnings", () => {
  assert.equal(runtimeTone("running"), "info");
  assert.equal(runtimeTone("starting"), "info");
  assert.equal(runtimeTone("degraded"), "warning");
  assert.equal(runtimeTone("stopping"), "warning");
  assert.equal(runtimeTone("stopped"), "neutral");
});

test("only a running runtime can be restarted", () => {
  assert.equal(canRestartRuntime({ status: "running", phase: "degraded" }), true);
  assert.equal(canRestartRuntime({ status: "running", phase: "starting" }), true);
  assert.equal(canRestartRuntime({ status: "stopping", phase: "stopping" }), false);
  assert.equal(canRestartRuntime({ status: "stopped" }), false);
});

test("the reason reads as a sentence", () => {
  assert.equal(
    runtimeReason({ status: "running", phaseReason: "the last execution failed; retrying with backoff" }),
    "The last execution failed; retrying with backoff.",
  );
  assert.equal(runtimeReason({ status: "running", phaseReason: "Already a sentence." }), "Already a sentence.");
  assert.equal(runtimeReason({ status: "running", phaseReason: "  " }), "");
  assert.equal(runtimeReason({ status: "running" }), "");
});
