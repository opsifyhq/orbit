import assert from "node:assert/strict";
import { test } from "node:test";

import { resourceSaveOutcome, saveThenAccess } from "./resource-save.ts";

test("a full save reports success and goes to the resource", () => {
  assert.deepEqual(
    resourceSaveOutcome({ mode: "edit", saved: "Agent saved", href: "/agents/a1", accessSaved: true }),
    { tone: "success", message: "Agent saved", href: "/agents/a1" },
  );
  assert.equal(
    resourceSaveOutcome({ mode: "create", saved: "Skill created", href: "/skills/s1", accessSaved: true }).href,
    "/skills/s1",
  );
});

test("a refused access change on edit keeps the user on the form", () => {
  const outcome = resourceSaveOutcome({
    mode: "edit",
    saved: "Agent team saved",
    href: "/agent-teams/t1",
    accessSaved: false,
  });
  assert.equal(outcome.tone, "warning");
  assert.equal(outcome.href, null);
  assert.match(outcome.message, /^Agent team saved, but access could not be updated/);
});

test("a proposal whose access change was refused does not leave the form", () => {
  const proposed = { mode: "edit", saved: "Change submitted for review", href: "/changes/p1" } as const;
  assert.equal(resourceSaveOutcome({ ...proposed, accessSaved: true }).href, "/changes/p1");
  assert.deepEqual(resourceSaveOutcome({ ...proposed, accessSaved: false }), {
    tone: "warning",
    message: "Change submitted for review, but access could not be updated. Fix it and use Save access.",
    href: null,
  });
});

test("a refused access change on create goes to the edit page, not the create form", () => {
  const outcome = resourceSaveOutcome({
    mode: "create",
    saved: "Connection created",
    href: "/connections/c1",
    accessSaved: false,
  });
  assert.equal(outcome.tone, "warning");
  assert.equal(outcome.href, "/connections/c1/edit");
  assert.match(outcome.message, /access could not be updated/);
});

test("the access chosen for a new item is saved for that item, after it exists", async () => {
  const calls: string[] = [];
  const create = async () => {
    calls.push("create");
    return { id: "w1" };
  };
  const access = (answer: boolean) => ({
    save: async (id: string) => {
      calls.push(`access ${id}`);
      return answer;
    },
  });
  assert.deepEqual(await saveThenAccess(create, access(true)), { item: { id: "w1" }, accessSaved: true });
  assert.deepEqual(calls, ["create", "access w1"]);
  // A refused access is reported next to the item, so the caller can save again without a second one.
  assert.deepEqual(await saveThenAccess(create, access(false)), { item: { id: "w1" }, accessSaved: false });
  // No access fields on the page (no license): nothing to save, nothing to report.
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
