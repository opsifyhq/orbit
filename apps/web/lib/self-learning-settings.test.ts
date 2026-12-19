import assert from "node:assert/strict";
import { test } from "node:test";

import {
  parseSelfLearningDraft,
  selfLearningDraft,
  type SelfLearningSettings,
} from "./self-learning-settings.ts";

const saved: SelfLearningSettings = {
  enabled: true,
  mode: "propose",
  resources: ["agent", "skill"],
  minToolCalls: 5,
  minTokens: 20_000,
  maxProposalsPerDay: 10,
  providerId: null,
  model: null,
  timeoutSeconds: 30,
  maxOutputTokens: 1_024,
};

test("unchanged settings save as they were loaded", () => {
  assert.deepEqual(parseSelfLearningDraft(selfLearningDraft(saved)), { settings: saved, errors: null });
});

test("an emptied number field is an error, not a 0", () => {
  const result = parseSelfLearningDraft({ ...selfLearningDraft(saved), minToolCalls: "" });
  assert.equal(result.settings, null);
  assert.match(result.errors?.minToolCalls ?? "", /1 to 10,000/);
});

test("numbers outside the API's limits are errors next to their fields", () => {
  const result = parseSelfLearningDraft({
    ...selfLearningDraft(saved),
    minToolCalls: "10001",
    minTokens: "1.5",
    maxProposalsPerDay: "0",
    maxOutputTokens: "4097",
  });
  assert.deepEqual(Object.keys(result.errors ?? {}).sort(), [
    "maxOutputTokens",
    "maxProposalsPerDay",
    "minTokens",
    "minToolCalls",
  ]);
  const edges = parseSelfLearningDraft({
    ...selfLearningDraft(saved),
    minToolCalls: "10000",
    minTokens: "10000000",
    maxProposalsPerDay: "1000",
    maxOutputTokens: "4096",
  });
  assert.equal(edges.errors, null);
});

test("an analysis provider needs a model, and the model is trimmed", () => {
  const missing = parseSelfLearningDraft({ ...selfLearningDraft(saved), providerId: "p1", model: "  " });
  assert.ok(missing.errors?.model);
  const given = parseSelfLearningDraft({ ...selfLearningDraft(saved), providerId: "p1", model: " gpt-x " });
  assert.equal(given.settings?.model, "gpt-x");
  // Heuristics only: no provider, no model needed.
  assert.equal(parseSelfLearningDraft({ ...selfLearningDraft(saved), model: "" }).settings?.model, null);
});
