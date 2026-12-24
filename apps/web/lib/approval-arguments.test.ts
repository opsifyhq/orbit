import assert from "node:assert/strict";
import { test } from "node:test";

import { actionRows, approvalArguments, approvalTitle, gitReview, rowValue, truncationNotice } from "./approval-arguments.ts";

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
  assert.equal(gitReview({ capability: "bash" }), null);
});

test("GitLab review needs a version 2 proposal for a commit, a push and a merge request", () => {
  for (const op of ["repo.commit", "repo.push", "merge_requests.create"]) {
    const change = { version: 2, operation: op, repository: "acme/platform/app", base: "main",
      branch: "orbit/1", baseSha: "1".repeat(40), head: "2".repeat(40), tree: "3".repeat(40) };
    const action = { connector: "gitlab", capability: op, argumentsTruncated: false,
      proposalDigest: "a".repeat(64),
      proposal: { version: 2, instance: { kind: "gitlab", origin: "https://gitlab.example" },
        repositoryId: 4711, attemptDigest: null, change } };
    const review = gitReview(action);
    assert.equal(review?.oid, op === "repo.commit" ? change.tree : change.head);
    assert.equal(review?.repository, "acme/platform/app");
    // No proposal, a GitHub-shaped one, or one without the project id: only rejectable.
    assert.equal(gitReview({ ...action, proposal: undefined })?.blocked, true);
    assert.equal(gitReview({ ...action, proposal: { ...change, version: 1 } })?.blocked, true);
    assert.equal(gitReview({ ...action, proposal: { ...action.proposal, repositoryId: 0 } })?.blocked, true);
    assert.equal(gitReview({ ...action, argumentsTruncated: true })?.blocked, true);
  }
  // A GitLab write from a worker that sends no proposal is never approvable.
  assert.equal(gitReview({ connector: "gitlab", capability: "repo.push" })?.blocked, true);
  // Other GitLab tools are not Git changes.
  assert.equal(gitReview({ connector: "gitlab", capability: "merge_requests.comment" }), null);
  assert.equal(gitReview({ connector: "gitlab", capability: "pulls.create" }), null);
});

test("a known action names its repository first", () => {
  const rows = actionRows("issues.comment", { owner: "acme", repo: "shop", number: 7, body: "Done" }, false);
  assert.deepEqual(rows, [
    ["repository", "acme/shop"],
    ["number", "7"],
    ["body", "Done"],
  ]);
});

test("any other action lists its plain arguments, so the target is in words", () => {
  const rows = actionRows(
    "messages.send",
    { chat_id: "-100200", text: "Release is out", parseMode: "html", extra: { nested: true } },
    false,
  );
  assert.deepEqual(rows, [
    ["chat id", "-100200"],
    ["text", "Release is out"],
    ["parse mode", "html"],
  ]);
});

test("two requests for different targets do not look the same", () => {
  const a = actionRows("posts.create", { channel: "#alerts", text: "x" }, false);
  const b = actionRows("posts.create", { channel: "#general", text: "x" }, false);
  assert.notDeepEqual(a, b);
});

test("creating or updating an issue shows its title", () => {
  const first = actionRows("issues.create", { owner: "acme", repo: "shop", title: "Checkout fails", labels: ["bug"] }, false);
  assert.deepEqual(first, [
    ["repository", "acme/shop"],
    ["title", "Checkout fails"],
    ["labels", "bug"],
  ]);
  const second = actionRows("issues.create", { owner: "acme", repo: "shop", title: "Search is slow", labels: ["bug"] }, false);
  assert.notDeepEqual(first, second);
  assert.deepEqual(actionRows("issues.update", { owner: "acme", repo: "shop", number: 7, title: "New title" }, false), [
    ["repository", "acme/shop"],
    ["number", "7"],
    ["title", "New title"],
  ]);
});

test("an unknown action on a repository does not repeat owner and repo", () => {
  const rows = actionRows("releases.create", { owner: "acme", repo: "shop", tag: "v1" }, false);
  assert.deepEqual(rows, [
    ["repository", "acme/shop"],
    ["tag", "v1"],
  ]);
});

test("a request is named by its action and what it is aimed at", () => {
  assert.equal(approvalTitle({ capability: "issues.comment", arguments: { number: 42 } }), "Comment on issue #42");
  assert.equal(approvalTitle({ capability: "repo.push", arguments: { branch: "fix/a" } }), "Push branch fix/a");
  // Cut arguments and an unknown action still have a name.
  assert.equal(approvalTitle({ capability: "issues.comment", arguments: '{"number":42…' }), "Comment on issue");
  assert.equal(approvalTitle({ capability: "releases.create" }), "Create releases");
  assert.equal(approvalTitle(null), "Action");
});
