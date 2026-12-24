import assert from "node:assert/strict";
import { test } from "node:test";
import { cannotSentence, ownerOnlySentence, rolePlural, whoCan, whoDecides } from "./role-can.ts";

test("a role is named in words", () => {
  assert.equal(rolePlural("viewer"), "Viewers");
  assert.equal(rolePlural("auditor"), "People with the auditor role");
  assert.equal(rolePlural(undefined), "People with your role");
});

test("who to ask lists the built-in roles that hold the permission", () => {
  assert.equal(whoCan("settings:write"), "an Owner");
  assert.equal(whoCan("approvals:decide"), "an Owner or Admin");
  assert.equal(whoCan("agents:write"), "an Owner, Admin or Operator");
  assert.equal(whoCan("no:such"), "an Owner");
});

test("the sentence names the role and the action, never a permission code", () => {
  const sentence = cannotSentence("viewer", "agents:write", "create agents");
  assert.equal(sentence, "Viewers cannot create agents. Ask an Owner, Admin or Operator.");
  assert.ok(!sentence.includes(":"));
});

test("an item somebody else owns names who can change it, not a role that cannot", () => {
  assert.equal(
    ownerOnlySentence("edit this agent"),
    "Only the owner of this item, a lead of its team, an Owner or an Admin can edit this agent.",
  );
  assert.equal(
    ownerOnlySentence("run this agent", "use"),
    "Only the owner of this item, a lead or member of its team, an Owner or an Admin can run this agent.",
  );
});

test("a request somebody else has to decide says who can", () => {
  assert.equal(whoDecides({ canDecide: true, needsOtherApprover: false }), null);
  assert.equal(
    whoDecides({ canDecide: false, needsOtherApprover: true }),
    "You started this run, so somebody else has to decide.",
  );
  assert.match(whoDecides({ canDecide: false, needsOtherApprover: false }) ?? "", /^Only the owner of this agent/);
});
