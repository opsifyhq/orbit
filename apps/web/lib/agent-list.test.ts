import assert from "node:assert/strict";
import { test } from "node:test";

import {
  DEFAULT_PARAMS,
  describeFilters,
  hasAnyFilter,
  listQuery,
  missingChoices,
  partialAgents,
  readParams,
  secondaryFilterCount,
  sortAgents,
  writeParams,
} from "./agent-list.ts";

test("readParams falls back to defaults for missing or unknown values", () => {
  assert.deepEqual(readParams(new URLSearchParams("")), DEFAULT_PARAMS);
  assert.deepEqual(readParams(new URLSearchParams("status=gone&sort=random&access=public")), DEFAULT_PARAMS);
  assert.deepEqual(readParams(new URLSearchParams("q=deploy&status=attention&team=none&access=org&sort=last_run")), {
    q: "deploy",
    status: "attention",
    team: "none",
    access: "org",
    sort: "last_run",
  });
});

test("writeParams leaves defaults out and round-trips", () => {
  assert.equal(writeParams(DEFAULT_PARAMS), "");
  assert.equal(writeParams({ ...DEFAULT_PARAMS, q: "  " }), "");
  const params = { ...DEFAULT_PARAMS, q: "nightly build", status: "paused" as const, team: "t1" };
  assert.deepEqual(readParams(new URLSearchParams(writeParams(params))), params);
});

test("filter counts and the API query", () => {
  assert.equal(secondaryFilterCount({ ...DEFAULT_PARAMS, team: "none", access: "private" }), 2);
  assert.equal(hasAnyFilter(DEFAULT_PARAMS), false);
  assert.equal(hasAnyFilter({ ...DEFAULT_PARAMS, status: "archived" }), true);
  assert.deepEqual(listQuery({ ...DEFAULT_PARAMS, status: "attention", access: "org" }), {
    q: undefined,
    team: undefined,
    visibility: "org",
    status: "current",
    attention: true,
  });
  assert.equal(listQuery({ ...DEFAULT_PARAMS, status: "paused" }).attention, undefined);
});

test("describeFilters names every active filter", () => {
  const parts = describeFilters(
    { q: " deploy ", status: "paused", team: "t1", access: "private", sort: "name" },
    () => "QA",
  );
  assert.deepEqual(parts, ["“deploy”", "Paused", "team QA", "Private access"]);
  assert.deepEqual(describeFilters({ ...DEFAULT_PARAMS, team: "none" }, () => ""), ["no access team"]);
});

test("sortAgents sorts by name, update time or last run", () => {
  const agents = [
    { name: "beta", updatedAt: "2026-01-02", activity: { lastRun: { at: "2026-02-01" } } },
    { name: "Alpha", updatedAt: "2026-01-01", activity: null },
    { name: "gamma", updatedAt: "2026-01-03", activity: { lastRun: { at: "2026-03-01" } } },
  ];
  assert.deepEqual(sortAgents(agents, "name").map((agent) => agent.name), ["Alpha", "beta", "gamma"]);
  assert.deepEqual(sortAgents(agents, "updated").map((agent) => agent.name), ["gamma", "beta", "Alpha"]);
  // Never ran goes last.
  assert.deepEqual(sortAgents(agents, "last_run").map((agent) => agent.name), ["gamma", "beta", "Alpha"]);
});

test("a list that stops before the last agent says so, and calls no choice missing", () => {
  const page = { items: [{ slug: "a1" }], total: 6200, nextCursor: "next" };
  assert.equal(partialAgents(page), "Only the first 1 of 6200 agents are listed here.");
  assert.equal(partialAgents({ ...page, nextCursor: null }), null);
  assert.equal(partialAgents(undefined), null);
  assert.deepEqual(missingChoices(["a1", "a2"], page.items), ["a2"]);
  assert.deepEqual(missingChoices(["a1", "a2"], page.items, true), []);
});
