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
  for (const op of ["repo.commit", "repo.push", "pulls.create", "repo.deliver"]) {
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

test("a combined delivery shows everything its one decision covers", () => {
  const args = { message: "Fix the intro", branch: "orbit/12", title: "Fix intro", base: "main", body: "Closes #12" };
  assert.deepEqual(actionRows("repo.deliver", args, true, "github"), [
    ["commit message", "Fix the intro"], ["branch", "orbit/12"], ["pull request", "Fix intro"],
    ["base", "main"], ["description", "Closes #12"],
  ]);
  assert.deepEqual(actionRows("repo.deliver", args, true, "gitlab").map(([label]) => label),
    ["commit message", "branch", "merge request", "target branch", "description"]);
  assert.equal(approvalTitle({ capability: "repo.deliver", connector: "github", arguments: args }),
    "Commit, push and open pull request: Fix intro");
  assert.equal(approvalTitle({ capability: "repo.deliver", connector: "gitlab", arguments: args }),
    "Commit, push and open merge request: Fix intro");
  // Without its proposal it can only be rejected, on either host.
  assert.equal(gitReview({ connector: "github", capability: "repo.deliver" })?.blocked, true);
  assert.equal(gitReview({ connector: "gitlab", capability: "repo.deliver" })?.blocked, true);
});

test("GitLab review needs a version 2 proposal for a commit, a push and a merge request", () => {
  for (const op of ["repo.commit", "repo.push", "merge_requests.create", "repo.deliver"]) {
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

test("a GitLab issue action names the project, the issue and what happens to it", () => {
  const close = {
    capability: "issues.update",
    connector: "gitlab",
    arguments: { project: "group/shop", iid: 7, state_event: "close" },
  };
  assert.equal(approvalTitle(close), "Update issue #7");
  assert.deepEqual(actionRows(close.capability, close.arguments, false, close.connector), [
    ["repository", "group/shop"],
    ["number", "7"],
    ["state", "close"],
  ]);
  const edit = { project: "group/shop", iid: 8, title: "New", description: "New text", labels: ["bug"], assigneeIds: [3, 4] };
  assert.deepEqual(actionRows("issues.update", edit, false, "gitlab"), [
    ["repository", "group/shop"],
    ["number", "8"],
    ["title", "New"],
    ["labels", "bug"],
    ["assignees", "3, 4"],
    ["description", "New text"],
  ]);
  assert.deepEqual(
    actionRows("issues.create", { project: "group/shop", title: "New", description: "Text", confidential: true }, false, "gitlab"),
    [
      ["repository", "group/shop"],
      ["title", "New"],
      ["confidential", "true"],
      ["description", "Text"],
    ],
  );
  const comment = { capability: "issues.comment", connector: "gitlab", arguments: { project: "group/shop", iid: 7, body: "Done" } };
  assert.equal(approvalTitle(comment), "Comment on issue #7");
  assert.deepEqual(actionRows("issues.comment", comment.arguments, false, "gitlab"), [
    ["repository", "group/shop"],
    ["number", "7"],
    ["body", "Done"],
  ]);
});

test("a name the code host does not read cannot stand in for the one it does", () => {
  const args = { owner: "safe", repo: "safe", project: "group/shop", number: 1, iid: 7, state: "open", state_event: "close" };
  assert.equal(approvalTitle({ capability: "issues.update", connector: "gitlab", arguments: args }), "Update issue #7");
  assert.deepEqual(actionRows("issues.update", args, false, "gitlab"), [
    ["repository", "group/shop"],
    ["number", "7"],
    ["state", "close"],
  ]);
  assert.equal(approvalTitle({ capability: "issues.update", connector: "github", arguments: args }), "Update issue #1");
  assert.deepEqual(actionRows("issues.update", args, false, "github"), [
    ["repository", "safe/safe"],
    ["number", "1"],
    ["state", "open"],
  ]);
});

test("a call that names no repository says that the connection's default is used", () => {
  const unnamed = ["repository", "Not named, so the connection's default"];
  assert.deepEqual(actionRows("issues.comment", { iid: 7, body: "x" }, false, "gitlab")[0], unnamed);
  // GitLab takes a project as text only, and GitHub needs the owner and the name.
  assert.deepEqual(actionRows("issues.comment", { project: 12, iid: 7, body: "x" }, false, "gitlab")[0], unnamed);
  assert.deepEqual(actionRows("issues.comment", { repo: "docs", number: 7, body: "x" }, false, "github")[0], unnamed);
  assert.deepEqual(actionRows("issues.comment", { projectId: "12", iid: 7, body: "x" }, false, "gitlab")[0], ["repository", "12"]);
  assert.deepEqual(actionRows("issues.comment", { repository: "acme/docs", number: 7, body: "x" }, false, "github")[0], [
    "repository",
    "acme/docs",
  ]);
});

test("the text of an issue or request is in view, and so is what is taken away", () => {
  assert.deepEqual(actionRows("issues.update", { owner: "acme", repo: "shop", number: 7, body: "Other text" }, false, "github"), [
    ["repository", "acme/shop"],
    ["number", "7"],
    ["description", "Other text"],
  ]);
  assert.deepEqual(
    actionRows("issues.update", { owner: "acme", repo: "shop", number: 7, body: "", labels: [], assignees: [] }, false, "github"),
    [
      ["repository", "acme/shop"],
      ["number", "7"],
      ["labels", "(none)"],
      ["assignees", "(none)"],
      ["description", "(empty)"],
    ],
  );
  assert.deepEqual(actionRows("pulls.create", { title: "Fix", head: "a", base: "main", body: "Why" }, true, "github").at(-1), [
    "description",
    "Why",
  ]);
  assert.deepEqual(
    actionRows("merge_requests.create", { title: "Fix", sourceBranch: "a", targetBranch: "main", description: "Why" }, true, "gitlab").at(-1),
    ["description", "Why"],
  );
});

test("no text of a request hides characters from the person who decides", () => {
  const body = "Fine\u202e\r\nReally\u{E0041}";
  const args = { owner: "acme", repo: "shop", number: 7, body };
  assert.deepEqual(actionRows("issues.comment", args, false, "github").at(-1), ["body", "Fine⟨U+202E⟩\nReally⟨U+E0041⟩"]);
  const { text, args: raw } = approvalArguments({ arguments: args });
  assert.match(text, /Fine⟨U\+202E⟩\\r\\nReally⟨U\+E0041⟩/);
  assert.equal(raw.body, body);
  assert.equal(approvalArguments({ arguments: '{"body":"a\u200b…' }).text, '{"body":"a⟨U+200B⟩…');
  assert.equal(rowValue("a\u202e"), "a⟨U+202E⟩");
  assert.equal(
    approvalTitle({ capability: "pulls.create", connector: "github", arguments: { title: "Fix\u202e it" } }),
    "Open pull request: Fix⟨U+202E⟩ it",
  );
  assert.equal(approvalTitle({ capability: "repo.commit", arguments: { message: "a\u{E0041}" } }), "Commit changes: a⟨U+E0041⟩");
  // An argument's name comes from the agent too.
  assert.deepEqual(actionRows("posts.create", { "to\u200b": "x" }, false), [["to⟨U+200B⟩", "x"]]);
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
