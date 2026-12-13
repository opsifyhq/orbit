import assert from "node:assert/strict";
import { test } from "node:test";

import {
  codeHostWords,
  deliveryLabel,
  deliveryView,
  nextStep,
  ranButNotDelivered,
  requirementLabel,
  requirementState,
  resultCodeHost,
} from "./delivery-result.ts";

test("every delivery result has words and only completion reads as success", () => {
  const all = ["pending", "incomplete", "partial", "validation_failed", "rejected", "cancelled", "uncertain", "completed", "unverified"];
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

test("a result on GitLab is worded for GitLab, and an unverified one says so", () => {
  // Version 1 results name no code host: the words stay GitHub's.
  assert.deepEqual(codeHostWords(undefined), { name: "GitHub", change: "pull request" });
  assert.match(nextStep("inspect_remote"), /Something reached GitHub.*pull requests/);
  assert.equal(requirementLabel("pull_request"), "Pull request verified");
  assert.equal(deliveryLabel("pending"), "Checking GitHub");
  // GitLab.
  assert.match(nextStep("inspect_remote", false, "gitlab"), /Something reached GitLab.*merge requests/);
  assert.match(nextStep("reconcile_writes", false, "gitlab"), /write to GitLab/);
  assert.equal(requirementLabel("pull_request", "gitlab"), "Merge request verified");
  assert.equal(requirementLabel("no_task_writes", "gitlab"), "No writes to GitLab");
  assert.equal(requirementLabel("guarantees", "gitlab"), "Verification available on GitLab");
  assert.equal(deliveryLabel("pending", "gitlab"), "Checking GitLab");
  // Not verified is neither a success nor "nothing delivered".
  assert.deepEqual(deliveryView("unverified"), { label: "Not verified", tone: "warning" });
  assert.equal(deliveryLabel("unverified", "gitlab"), "Not verified");
  assert.match(nextStep("inspect_remote", false, "gitlab", "unverified"), /cannot verify this on GitLab yet/);
  assert.equal(ranButNotDelivered("succeeded", "unverified"), true);
  assert.equal(resultCodeHost({ evidence: { codeHost: "gitlab" } }), "gitlab");
  assert.equal(resultCodeHost({ evidence: { pull: { number: 1 } } }), undefined);
  assert.equal(resultCodeHost(null), undefined);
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
