import assert from "node:assert/strict";
import { test } from "node:test";

import { TEAM_MODE_WORDS, teamWorksOnCode } from "./team-code-work.ts";

test("a team is not asked about repositories by default", () => {
  assert.equal(teamWorksOnCode({}), false);
  assert.equal(teamWorksOnCode({ repository: "  ", branch: "", repositories: [], workSource: null }), false);
});

test("any saved repository setting makes it a code team", () => {
  assert.equal(teamWorksOnCode({ repository: "owner/repo" }), true);
  assert.equal(teamWorksOnCode({ branch: "main" }), true);
  assert.equal(teamWorksOnCode({ repositories: [{ repository: "a/b" }] }), true);
  // A work source that is switched off is still saved, and must stay reachable.
  assert.equal(teamWorksOnCode({ workSource: { enabled: false } }), true);
});

test("every mode has plain words and keeps its technical name", () => {
  for (const mode of ["native", "pipeline", "workflow"] as const) {
    const words = TEAM_MODE_WORDS[mode];
    assert.ok(words.title && words.description && words.technical);
    assert.doesNotMatch(`${words.title} ${words.description}`, /subagent|pipeline|—/i);
  }
});
