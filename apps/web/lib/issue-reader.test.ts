import assert from "node:assert/strict";
import { test } from "node:test";

import { issueReader, requestKeyFor } from "./issue-reader.ts";

test("a guide reuses the reader of its connection, never an archived one", () => {
  const labels = { githubIssueReader: "c1" };
  const agents = [
    { id: "old", status: "archived", labels },
    { id: "other", status: "active", labels: { githubIssueReader: "c2" } },
    { id: "reader", status: "active", labels },
    { id: "plain", status: "active", labels: null },
  ];
  assert.equal(issueReader(agents, "githubIssueReader", "c1")?.id, "reader");
  assert.equal(issueReader(agents.slice(0, 2), "githubIssueReader", "c1"), undefined);
  assert.equal(issueReader(agents, "gitlabIssueReader", "c1"), undefined);
  assert.equal(issueReader(agents, "githubIssueReader", undefined), undefined);
  assert.equal(issueReader(undefined, "githubIssueReader", "c1"), undefined);
});

test("a reader that this person may not run is not used", () => {
  const labels = { githubIssueReader: "c1" };
  const locked = { id: "locked", status: "active", labels, canUse: false };
  assert.equal(issueReader([locked], "githubIssueReader", "c1"), undefined);
  assert.equal(issueReader([locked, { ...locked, id: "own", canUse: true }], "githubIssueReader", "c1")?.id, "own");
});

test("the same start keeps its key, another one gets a new key", () => {
  let made = 0;
  const create = () => `key-${(made += 1)}`;
  const first = requestKeyFor(null, "issue 42", create);
  assert.equal(requestKeyFor(first, "issue 42", create).key, "key-1");
  assert.equal(requestKeyFor(first, "issue 43", create).key, "key-2");
  assert.equal(requestKeyFor(null, "issue 42", create).key, "key-3");
});
