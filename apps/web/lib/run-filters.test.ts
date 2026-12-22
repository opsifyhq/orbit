import assert from "node:assert/strict";
import { test } from "node:test";

import { RUN_FILTERS, periodParam, periodSince, runCountsText, runFilter, runFilterOptions, runsHref } from "./run-filters.ts";

test("every status is in one group", () => {
  const all = RUN_FILTERS.flatMap((item) => item.query.status?.split(",") ?? []);
  assert.deepEqual([...all].sort(), [
    "cancelled", "dispatched", "failed", "queued", "rejected", "running", "succeeded", "timed_out",
  ]);
  // A waiting run is asked for as that, never counted as running too.
  assert.deepEqual(runFilter("awaiting_approval").query, { waiting: true });
  assert.equal(runFilter("running").query.waiting, false);
});

test("older addresses still open the list they named", () => {
  assert.equal(runFilter("active").value, "active");
  assert.equal(runFilter("dispatched").value, "running");
  assert.equal(runFilter("timed_out").value, "failed");
  assert.equal(runFilter("rejected").value, "cancelled");
  assert.equal(runFilter("nonsense").value, "all");
  assert.equal(runFilter(null).value, "all");
  assert.ok(runFilterOptions("active").some((item) => item.value === "active"));
  assert.ok(!runFilterOptions("all").some((item) => item.value === "active"));
});

test("a period is a start time", () => {
  const now = new Date("2026-01-31T12:00:00Z");
  assert.equal(periodSince("24h", now), "2026-01-30T12:00:00.000Z");
  assert.equal(periodSince("", now), undefined);
  assert.equal(periodParam("7d"), "7d");
  assert.equal(periodParam("century"), "");
});

test("a tile links to the runs it counts", () => {
  assert.equal(runsHref("all"), "/executions");
  assert.equal(runsHref("queued"), "/executions?status=queued");
  assert.equal(runsHref("failed", { period: "24h", archivedToo: true }), "/executions?status=failed&period=24h&view=all");
});

test("running and queued are said apart", () => {
  assert.equal(runCountsText({ running: 2, queued: 3 }), "2 running, 3 queued");
  assert.equal(runCountsText({ running: 0, queued: 1 }), "1 queued");
  assert.equal(runCountsText({ running: 0, queued: 0 }), "");
});
