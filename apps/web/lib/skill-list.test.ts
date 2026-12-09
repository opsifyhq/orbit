import assert from "node:assert/strict";
import { test } from "node:test";

import {
  DEFAULT_PARAMS,
  hasAnyFilter,
  listSkills,
  readParams,
  secondaryFilterCount,
  skillHealth,
  writeParams,
  type ListedSkill,
} from "./skill-list.ts";

const skill = (name: string, extra: Partial<ListedSkill> = {}): ListedSkill => ({
  id: name,
  slug: name.toLowerCase().replace(/\s+/g, "-"),
  name,
  description: `${name} description`,
  visibility: "org",
  ownerTeamId: null,
  updatedAt: "2026-01-01T00:00:00Z",
  ...extra,
});

const users: Record<string, string[]> = { "qa-skill": ["agent"], "mr-workflow": ["agent", "team"] };
const usersOf = (slug: string) => users[slug] ?? [];

test("params round-trip through the URL and drop defaults", () => {
  assert.equal(writeParams(DEFAULT_PARAMS), "");
  const params = { ...DEFAULT_PARAMS, q: "git", usage: "unused" as const, sort: "updated" as const };
  const query = writeParams(params);
  assert.deepEqual(readParams(new URLSearchParams(query)), params);
});

test("unknown URL values fall back to defaults", () => {
  assert.deepEqual(
    readParams(new URLSearchParams("usage=maybe&sort=random&access=public")),
    DEFAULT_PARAMS,
  );
});

test("filter counts follow search, team and access", () => {
  const skills = [skill("QA Skill"), skill("MR Workflow"), skill("appspace rollout", { visibility: "private" })];
  const result = listSkills(skills, { ...DEFAULT_PARAMS, access: "org" }, usersOf, true);
  assert.deepEqual(result.counts, { all: 2, used: 2, unused: 0 });
  const searched = listSkills(skills, { ...DEFAULT_PARAMS, q: "zzz" }, usersOf, true);
  assert.deepEqual(searched.counts, { all: 0, used: 0, unused: 0 });
});

test("usage is neither filtered nor counted until it is known", () => {
  const skills = [skill("QA Skill"), skill("appspace rollout")];
  const result = listSkills(skills, { ...DEFAULT_PARAMS, usage: "unused" }, () => [], false);
  assert.equal(result.counts, null);
  assert.equal(result.visible.length, 2);
});

test("name sort ignores case", () => {
  const skills = [skill("QA Skill"), skill("appspace rollout"), skill("MR Workflow")];
  const names = listSkills(skills, DEFAULT_PARAMS, usersOf, true).visible.map((item) => item.name);
  assert.deepEqual(names, ["appspace rollout", "MR Workflow", "QA Skill"]);
});

test("sort by usage and by update time", () => {
  const skills = [
    skill("QA Skill", { updatedAt: "2026-03-01T00:00:00Z" }),
    skill("appspace rollout", { updatedAt: "2026-04-01T00:00:00Z" }),
    skill("MR Workflow", { updatedAt: "2026-02-01T00:00:00Z" }),
  ];
  const byUsage = listSkills(skills, { ...DEFAULT_PARAMS, sort: "usage" }, usersOf, true).visible;
  assert.deepEqual(byUsage.map((item) => item.name), ["MR Workflow", "QA Skill", "appspace rollout"]);
  const byUpdate = listSkills(skills, { ...DEFAULT_PARAMS, sort: "updated" }, usersOf, true).visible;
  assert.deepEqual(byUpdate.map((item) => item.name), ["appspace rollout", "QA Skill", "MR Workflow"]);
});

test("filter counts and reset detection", () => {
  assert.equal(secondaryFilterCount({ ...DEFAULT_PARAMS, team: "none", access: "private" }), 2);
  assert.equal(hasAnyFilter(DEFAULT_PARAMS), false);
  assert.equal(hasAnyFilter({ ...DEFAULT_PARAMS, sort: "usage" }), false);
  assert.equal(hasAnyFilter({ ...DEFAULT_PARAMS, q: " " }), false);
  assert.equal(hasAnyFilter({ ...DEFAULT_PARAMS, usage: "used" }), true);
});

test("health puts a missing description first and claims Not used only when known", () => {
  assert.equal(skillHealth("", 3, true), "needs_description");
  assert.equal(skillHealth("Does things", 0, true), "unused");
  assert.equal(skillHealth("Does things", 0, false), "ready");
  assert.equal(skillHealth("Does things", 2, true), "ready");
});
