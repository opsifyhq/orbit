import assert from "node:assert/strict";
import { test } from "node:test";

import { resourceSaveOutcome, saveThenAccess, withNewItemAccess } from "./resource-save.ts";

test("a full save reports success and goes to the resource", () => {
  assert.deepEqual(
    resourceSaveOutcome({ saved: "Agent saved", href: "/agents/a1", accessSaved: true }),
    { tone: "success", message: "Agent saved", href: "/agents/a1" },
  );
});

test("the access of a new item goes with its create request", () => {
  assert.equal(withNewItemAccess("/api/v1/skills"), "/api/v1/skills");
  assert.equal(withNewItemAccess("/api/v1/skills", { visibility: "private" }), "/api/v1/skills?visibility=private");
  assert.equal(
    withNewItemAccess("/api/v1/agent-teams", { visibility: "team", ownerTeamId: "t 1" }),
    "/api/v1/agent-teams?visibility=team&ownerTeamId=t+1",
  );
});

test("a refused access change on edit keeps the user on the form", () => {
  const outcome = resourceSaveOutcome({
    saved: "Agent team saved",
    href: "/agent-teams/t1",
    accessSaved: false,
  });
  assert.equal(outcome.tone, "warning");
  assert.equal(outcome.href, null);
  assert.match(outcome.message, /^Agent team saved, but access could not be updated/);
});

test("a proposal whose access change was refused does not leave the form", () => {
  const proposed = { saved: "Change submitted for review", href: "/changes/p1" } as const;
  assert.equal(resourceSaveOutcome({ ...proposed, accessSaved: true }).href, "/changes/p1");
  assert.deepEqual(resourceSaveOutcome({ ...proposed, accessSaved: false }), {
    tone: "warning",
    message: "Change submitted for review, but access could not be updated. Fix it and use Save access.",
    href: null,
  });
});

test("the access chosen for an item is saved for that item, after the item", async () => {
  const calls: string[] = [];
  const create = async () => {
    calls.push("save");
    return { id: "w1" };
  };
  const access = (answer: boolean) => ({
    save: async (id: string) => {
      calls.push(`access ${id}`);
      return answer;
    },
  });
  assert.deepEqual(await saveThenAccess(create, access(true)), { item: { id: "w1" }, accessSaved: true });
  assert.deepEqual(calls, ["save", "access w1"]);
  // A refused access is reported next to the item, so the caller can save again without a second one.
  assert.deepEqual(await saveThenAccess(create, access(false)), { item: { id: "w1" }, accessSaved: false });
  // No access to save afterwards (no license, or it went with the create request): nothing to report.
  assert.equal((await saveThenAccess(create, null)).accessSaved, true);
});

test("an item that was not saved gets no access request", async () => {
  let asked = false;
  await assert.rejects(
    saveThenAccess(
      () => Promise.reject(new Error("refused")),
      { save: async () => (asked = true) },
    ),
    /refused/,
  );
  assert.equal(asked, false);
});
