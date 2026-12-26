import assert from "node:assert/strict";
import { test } from "node:test";

import { GITHUB_GUIDE, GITLAB_GUIDE } from "./issue-guide.ts";

test("a GitHub issue link gives the repository and the number, and nothing else does", () => {
  const parse = (text: string) => GITHUB_GUIDE.parse(text, "https://github.com");
  assert.deepEqual(parse(" https://github.com/acme/app.web/issues/42/ "), { project: "acme/app.web", number: 42 });
  for (const text of [
    "",
    "acme/app#42",
    "http://github.com/acme/app/issues/42",
    "https://github.com.example.com/acme/app/issues/42",
    "https://github.com/acme/app/pull/42",
    "https://github.com/acme/app/issues/0",
    "https://github.com/acme/app/issues/4294967296",
    "https://github.com/acme/../issues/1",
    `https://github.com/acme/${"a".repeat(101)}/issues/1`,
  ])
    assert.equal(parse(text), null, text);
});

test("a repository list bounds the guide, whatever the case", () => {
  assert.equal(GITHUB_GUIDE.inScope({}, "acme/app"), true);
  assert.equal(GITHUB_GUIDE.inScope({ allowedRepositories: [" "] }, "acme/app"), true);
  assert.equal(GITHUB_GUIDE.inScope({ allowedRepositories: ["Acme/App"] }, "acme/app"), true);
  assert.equal(GITHUB_GUIDE.inScope({ allowedRepositories: ["acme/other"] }, "acme/app"), false);
});

test("each host asks the worker and reads its answer in its own way", () => {
  const issue = { project: "acme/app", number: 7 };
  assert.deepEqual(GITHUB_GUIDE.payload("c1", issue), {
    githubIssueLookup: { connectionId: "c1", owner: "acme", repo: "app", number: 7 },
  });
  assert.deepEqual(GITLAB_GUIDE.payload("c1", issue), {
    gitlabIssueLookup: { connectionId: "c1", project: "acme/app", number: 7 },
  });
  const github = { githubIssue: { title: "T", repository: "acme/app", number: 7, state: "open", comments: 1 } };
  assert.deepEqual(GITHUB_GUIDE.facts(github), {
    title: "T",
    project: "acme/app",
    number: 7,
    status: "open · 1 comment",
    url: "https://github.com/acme/app/issues/7",
  });
  const gitlab = { gitlabIssue: { title: "T", project: "acme/app", number: 7, state: null, url: "javascript:x" } };
  assert.deepEqual(GITLAB_GUIDE.facts(gitlab), {
    title: "T",
    project: "acme/app",
    number: 7,
    status: "",
    url: undefined,
  });
  assert.equal(GITHUB_GUIDE.facts(gitlab), null);
  assert.equal(GITLAB_GUIDE.facts(null), null);
});
