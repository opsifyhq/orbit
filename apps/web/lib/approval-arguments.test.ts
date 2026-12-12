import assert from "node:assert/strict";
import { test } from "node:test";

import { approvalArguments, gitReview, rowValue, truncationNotice } from "./approval-arguments.ts";

test("complete arguments are shown whole without a notice", () => {
  const value = approvalArguments({
    arguments: { command: "ls" },
    argumentsBytes: 16,
    argumentsTruncated: false,
  });
  assert.deepEqual(value.args, { command: "ls" });
  assert.equal(value.truncated, false);
  assert.match(value.text, /"command": "ls"/);
  assert.equal(truncationNotice(value), null);
});

test("truncated arguments carry the size in a visible notice", () => {
  const value = approvalArguments({
    arguments: '{"command":"echo … [4000 of 70000 bytes left out here] …\nrm -rf /"}',
    argumentsBytes: 70000,
    argumentsTruncated: true,
  });
  assert.equal(value.truncated, true);
  assert.deepEqual(value.args, {});
  assert.match(value.text, /rm -rf/);
  assert.match(truncationNotice(value) ?? "", /too long to show in full, 70,000 bytes/);
});

test("a string from an older worker counts as truncated", () => {
  const value = approvalArguments({ arguments: '{"command":"echo hi…' });
  assert.equal(value.truncated, true);
  assert.match(truncationNotice(value) ?? "", /too long to show in full\. /);
});

test("long summary values are marked, short ones are not", () => {
  assert.equal(rowValue("short"), "short");
  const long = rowValue("x".repeat(1500));
  assert.ok(long.startsWith("x".repeat(1000)));
  assert.match(long, /truncated; see Full arguments\)$/);
});

test("GitHub review binds the tree for a commit and the head for remote operations", () => {
  for (const op of ["repo.commit", "repo.push", "pulls.create"]) {
    const action = { connector: "github", capability: op, argumentsTruncated: false,
      proposalDigest: "a".repeat(64), proposal: { version: 1, operation: op,
        repository: "acme/app", base: "main", branch: "orbit/1", baseSha: "1".repeat(40),
        head: "2".repeat(40), tree: "3".repeat(40) } };
    assert.equal(gitReview(action)?.oid, op === "repo.commit" ? action.proposal.tree : action.proposal.head);
    assert.equal(gitReview({ ...action, argumentsTruncated: true })?.blocked, true);
    assert.equal(gitReview({ ...action, proposal: undefined })?.blocked, true);
  }
  assert.equal(gitReview({ connector: "gitlab", capability: "repo.push" }), null);
  assert.equal(gitReview({ capability: "bash" }), null);
});
