import assert from "node:assert/strict";
import { test } from "node:test";

import {
  gitlabProjectInScope,
  gitlabWebRoot,
  parseGitlabIssueLink,
  parseGitlabIssueTarget,
} from "./gitlab-issue-link.ts";

test("the instance's web address comes from the connection", () => {
  assert.equal(gitlabWebRoot({ baseUrl: "https://gitlab.example/api/v4/" }), "https://gitlab.example");
  assert.equal(gitlabWebRoot({ baseUrl: "https://host.example/gitlab/api/v4" }), "https://host.example/gitlab");
  assert.equal(
    gitlabWebRoot({ baseUrl: "http://gitlab.internal:8080/api/v4", cloneBaseUrl: "https://git.example/" }),
    "https://git.example",
  );
  // A connection that names no instance reads nothing: no public host stands in.
  assert.equal(gitlabWebRoot({}), null);
  assert.equal(gitlabWebRoot(null), null);
  assert.equal(gitlabWebRoot({ baseUrl: " " }), null);
  assert.equal(gitlabWebRoot({ cloneBaseUrl: "https://git.example" }), null);
});

test("the guide reads a link on the instance or the project's own reference", () => {
  const root = "http://gitlab.internal:8080";
  assert.deepEqual(parseGitlabIssueTarget("http://gitlab.internal:8080/group/app/-/issues/7", root), {
    project: "group/app",
    number: 7,
  });
  // People reach the instance at another address: the reference names no host.
  assert.deepEqual(parseGitlabIssueTarget(" group/sub/app#12 ", root), { project: "group/sub/app", number: 12 });
  // A link on another host is still not read, and a reference is whole.
  assert.equal(parseGitlabIssueTarget("https://gitlab.public.example/group/app/-/issues/7", root), null);
  assert.equal(parseGitlabIssueTarget("app#7", root), null);
  assert.equal(parseGitlabIssueTarget("group/app#0", root), null);
  assert.equal(parseGitlabIssueTarget("group/../app#7", root), null);
  assert.equal(parseGitlabIssueTarget("group/app#7 extra", root), null);
});

test("an issue link is read only on the connection's instance", () => {
  const root = "https://gitlab.example";
  assert.deepEqual(parseGitlabIssueLink(" https://gitlab.example/group/sub/app/-/issues/7/ ", root), {
    project: "group/sub/app",
    number: 7,
  });
  assert.deepEqual(parseGitlabIssueLink("https://GitLab.example/group/app/-/issues/12", root), {
    project: "group/app",
    number: 12,
  });
  // Another instance, a look-alike host, another kind of page, and a bad number.
  assert.equal(parseGitlabIssueLink("https://other.example/group/app/-/issues/7", root), null);
  assert.equal(parseGitlabIssueLink("https://gitlab.example.evil.test/group/app/-/issues/7", root), null);
  assert.equal(parseGitlabIssueLink("https://gitlab.example/group/app/-/merge_requests/7", root), null);
  assert.equal(parseGitlabIssueLink("https://gitlab.example/group/app/-/issues/0", root), null);
  assert.equal(parseGitlabIssueLink("https://gitlab.example/group/app/-/issues/99999999999", root), null);
  assert.equal(parseGitlabIssueLink("https://gitlab.example/app/-/issues/7", root), null);
  assert.equal(parseGitlabIssueLink("https://gitlab.example/group/../app/-/issues/7", root), null);
  assert.equal(parseGitlabIssueLink("gitlab.example/group/app/-/issues/7", root), null);
  // An instance below a path keeps the path out of the project.
  assert.deepEqual(parseGitlabIssueLink("https://host.example/gitlab/group/app/-/issues/3", "https://host.example/gitlab/"), {
    project: "group/app",
    number: 3,
  });
});

test("the connection's allowed projects bound which project is read", () => {
  assert.equal(gitlabProjectInScope({}, "group/app"), true);
  assert.equal(gitlabProjectInScope({ allowedProjects: ["/Group/App/"] }, "group/app"), true);
  assert.equal(gitlabProjectInScope({ allowedProjects: ["group/other"] }, "group/app"), false);
  // A project is named whole: a group or a shorter path does not include it.
  assert.equal(gitlabProjectInScope({ allowedProjects: ["group"] }, "group/app"), false);
  assert.equal(gitlabProjectInScope({ allowedProjects: [" ", 7] }, "group/app"), true);
});
