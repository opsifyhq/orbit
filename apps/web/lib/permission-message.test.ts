import assert from "node:assert/strict";
import { test } from "node:test";

import { PERMISSION_LABELS } from "./access.ts";
import { apiErrorFromBody } from "./http.ts";
import { permissionMessage } from "./permission-message.ts";

test("a refused permission reads as a sentence, never as a code", () => {
  assert.equal(
    permissionMessage("missing permission agents:write"),
    "People with your role cannot create and edit agents. Ask an Owner, Admin or Operator.",
  );
  assert.equal(
    permissionMessage("missing permission settings:write"),
    // The same permission gates agent teams, workers, notifications and variable sets.
    "Your role cannot change agent teams, workers, notifications, worker variables or settings. Ask an Owner.",
  );
  for (const permission of Object.keys(PERMISSION_LABELS)) {
    const sentence = permissionMessage(`missing permission ${permission}`);
    assert.equal(sentence.includes(permission), false, sentence);
    assert.equal(sentence.includes("missing permission"), false, sentence);
  }
});

test("a permission the interface has no words for still shows no code", () => {
  assert.equal(permissionMessage("missing permission future:thing"), "Your role cannot do this. Ask an Owner.");
});

test("other refusals keep their own message", () => {
  assert.equal(permissionMessage("No ORBIT role mapped"), "No ORBIT role mapped");
  assert.equal(permissionMessage("only the owner can manage this agent"), "only the owner can manage this agent");
});

test("every API error passes through the translation and keeps its status and code", () => {
  const error = apiErrorFromBody(403, { error: { code: "forbidden", message: "missing permission approvals:decide" } });
  assert.equal(error.status, 403);
  assert.equal(error.code, "forbidden");
  assert.equal(error.message, "People with your role cannot decide approvals. Ask an Owner or Admin.");
  assert.equal(
    apiErrorFromBody(403, "missing permission audit:read").message,
    "People with your role cannot view the audit log. Ask an Owner or Admin.",
  );
});
