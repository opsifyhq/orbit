import assert from "node:assert/strict";
import { test } from "node:test";

import { autoModeDraft, parseAutoModeDraft, type AutoModeSettings } from "./auto-mode-settings.ts";

const saved: AutoModeSettings = {
  enabled: false,
  protocol: "openai_compatible",
  providerId: null,
  model: null,
  timeoutSeconds: 15,
  maxOutputTokens: 256,
  fallback: "ask",
  maxCallsPerExecution: 100,
  maxTokensPerExecution: 100_000,
};

test("unchanged settings save as they were loaded", () => {
  assert.deepEqual(parseAutoModeDraft(autoModeDraft(saved), "save"), { settings: saved, errors: null });
});

test("an emptied number field is an error, not a 0", () => {
  const result = parseAutoModeDraft({ ...autoModeDraft(saved), maxCallsPerExecution: "" }, "save");
  assert.equal(result.settings, null);
  assert.equal(result.errors?.maxCallsPerExecution, "Enter a whole number of at least 1.");
});

test("numbers outside the API's limits are errors next to their fields", () => {
  const result = parseAutoModeDraft(
    {
      ...autoModeDraft(saved),
      timeoutSeconds: "121",
      maxOutputTokens: "0",
      maxCallsPerExecution: "2.5",
      maxTokensPerExecution: "4294967296",
    },
    "save",
  );
  assert.match(result.errors?.timeoutSeconds ?? "", /1 to 120/);
  assert.match(result.errors?.maxOutputTokens ?? "", /1 to 4,096/);
  assert.ok(result.errors?.maxCallsPerExecution);
  // The API stores these as u32: one more is refused when the JSON is read.
  assert.match(result.errors?.maxTokensPerExecution ?? "", /4,294,967,295/);
  const edges = parseAutoModeDraft(
    { ...autoModeDraft(saved), timeoutSeconds: "120", maxOutputTokens: "4096", maxTokensPerExecution: "4294967295" },
    "save",
  );
  assert.equal(edges.errors, null);
});

test("enabling, and any test, needs a provider and a model", () => {
  const off = parseAutoModeDraft(autoModeDraft(saved), "save");
  assert.equal(off.errors, null);
  const enabled = parseAutoModeDraft({ ...autoModeDraft(saved), enabled: true, model: " " }, "save");
  assert.deepEqual(Object.keys(enabled.errors ?? {}).sort(), ["model", "providerId"]);
  const tested = parseAutoModeDraft(autoModeDraft(saved), "test");
  assert.deepEqual(Object.keys(tested.errors ?? {}).sort(), ["model", "providerId"]);
  const ready = parseAutoModeDraft({ ...autoModeDraft(saved), enabled: true, providerId: "p1", model: " m " }, "save");
  assert.equal(ready.settings?.model, "m");
});
