import assert from "node:assert/strict";
import { test } from "node:test";

import { connectionUsageSummary, connectionUserHref, kindWord } from "./connection-usage-meta.ts";

const user = (kind: string, id = kind) => ({ kind, id, name: id, href: connectionUserHref({ kind, id }) });

test("each kind of user links to where it is shown; responsibilities have no page", () => {
  assert.equal(connectionUserHref({ kind: "agent", id: "a1" }), "/agents/a1");
  assert.equal(connectionUserHref({ kind: "agent_team", id: "t1" }), "/agent-teams/t1");
  assert.equal(connectionUserHref({ kind: "environment", id: "e1" }), "/environments/e1");
  assert.equal(connectionUserHref({ kind: "worker_profile", id: "p1" }), "/workers");
  assert.equal(connectionUserHref({ kind: "responsibility", id: "r1" }), null);
  // A kind this build does not know is named, not sent to an unrelated page.
  assert.equal(connectionUserHref({ kind: "something_new", id: "x" }), null);
});

test("the summary counts responsibilities with the other users", () => {
  const users = [user("agent"), user("responsibility", "r1"), user("responsibility", "r2")];
  assert.equal(connectionUsageSummary({ users, hidden: 0 }), "1 agent, 2 responsibilities");
  assert.equal(connectionUsageSummary({ users: [user("responsibility")], hidden: 1 }), "1 responsibility, 1 you cannot see");
  assert.equal(connectionUsageSummary({ users: [], hidden: 0 }), "Not used");
  assert.equal(kindWord("responsibility"), "responsibility");
  assert.equal(kindWord("environment"), "environment mapping");
  assert.equal(kindWord("something_new"), "something new");
});
