import assert from "node:assert/strict";
import { test } from "node:test";

import {
  deliveryView,
  nextStep,
  ranButNotDelivered,
  requirementLabel,
  requirementState,
} from "./delivery-result.ts";

test("every delivery result has words and only completion reads as success", () => {
  const all = ["pending", "incomplete", "partial", "validation_failed", "rejected", "cancelled", "uncertain", "completed"];
  for (const result of all) {
    const view = deliveryView(result);
    assert.ok(view?.label, result);
    assert.equal(view.tone === "success", result === "completed", result);
  }
  assert.equal(deliveryView(null), null);
  assert.equal(deliveryView("something new"), null);
});

test("the next step tells the operator not to repeat an unconfirmed write", () => {
  assert.equal(nextStep("none"), "");
  assert.match(nextStep("reconcile_writes"), /do not start this again/);
  assert.match(nextStep("inspect_remote"), /before starting this again/);
  assert.match(nextStep("none", true), /another attempt/);
  assert.equal(nextStep("unknown"), "");
});

test("requirements and their states are named", () => {
  assert.equal(requirementLabel("check:node-test-v1"), "Check node-test-v1");
  assert.equal(requirementLabel("issue_link"), "Closes the issue");
  assert.equal(requirementLabel("new_rule"), "new_rule");
  assert.equal(requirementState("missing").label, "No proof");
  assert.equal(requirementState("odd").label, "odd");
});

test("a finished run without a delivery is called out", () => {
  assert.equal(ranButNotDelivered("succeeded", "partial"), true);
  assert.equal(ranButNotDelivered("succeeded", "completed"), false);
  assert.equal(ranButNotDelivered("succeeded", "pending"), false);
  assert.equal(ranButNotDelivered("failed", "incomplete"), false);
  assert.equal(ranButNotDelivered("succeeded", undefined), false);
});
