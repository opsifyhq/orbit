import assert from "node:assert/strict";
import { test } from "node:test";

import {
  formatDateTime,
  formatDuration,
  formatElapsed,
  formatTimeout,
  formatTokens,
  settleTimeoutMinutes,
  timeoutMinutes,
  timeoutSecondsFromMinutes,
} from "./utils.ts";

test("elapsed time never shows 60 of a smaller unit", () => {
  assert.equal(formatElapsed(0), "0ms");
  assert.equal(formatElapsed(605), "605ms");
  assert.equal(formatElapsed(4_200), "4.2s");
  assert.equal(formatElapsed(59_940), "59.9s");
  assert.equal(formatElapsed(59_960), "1m 0s");
  assert.equal(formatElapsed(119_600), "2m 0s");
  assert.equal(formatElapsed(125_000), "2m 5s");
  assert.equal(formatElapsed(3_599_600), "1h 0m");
});

test("long runs use hours and days", () => {
  assert.equal(formatElapsed(3 * 3_600_000), "3h 0m");
  assert.equal(formatElapsed(3 * 3_600_000 + 12 * 60_000), "3h 12m");
  assert.equal(formatElapsed(26 * 3_600_000), "1d 2h");
});

test("a date and time names its time zone", () => {
  const zone = process.env.TZ;
  try {
    process.env.TZ = "UTC";
    assert.match(formatDateTime("2026-01-01T14:03:22Z"), /14:03:22.* UTC$/);
  } finally {
    if (zone === undefined) delete process.env.TZ;
    else process.env.TZ = zone;
  }
  assert.equal(formatDateTime(null), "—");
});

test("durations tolerate missing and invalid dates", () => {
  assert.equal(formatDuration(null), "—");
  assert.equal(formatDuration("not a date", "2026-01-01T00:00:00Z"), "—");
  assert.equal(formatDuration("2026-01-01T00:00:00Z", "2026-01-01T00:02:05Z"), "2m 5s");
  // A clock skew that puts the end before the start is not a negative duration.
  assert.equal(formatDuration("2026-01-01T00:00:10Z", "2026-01-01T00:00:00Z"), "0ms");
});

test("token counts switch unit before they overflow it", () => {
  assert.equal(formatTokens(undefined), "—");
  assert.equal(formatTokens(0), "0");
  assert.equal(formatTokens(999), "999");
  assert.equal(formatTokens(1_500), "1.5k");
  assert.equal(formatTokens(999_940), "999.9k");
  assert.equal(formatTokens(999_960), "1.0M");
  assert.equal(formatTokens(2_500_000), "2.5M");
});

test("timeouts read in minutes and convert back to seconds", () => {
  assert.equal(formatTimeout(300), "5 min");
  assert.equal(formatTimeout(30), "30 s");
  assert.equal(formatTimeout(90), "1m 30s");
  assert.equal(formatTimeout(0), "—");
  assert.equal(timeoutMinutes(300), 5);
  assert.equal(timeoutMinutes(30), 0.5);
});

test("a typed timeout is used only when it is a time the API accepts", () => {
  assert.equal(timeoutSecondsFromMinutes("5"), 300);
  assert.equal(timeoutSecondsFromMinutes(" 0.5 "), 30);
  assert.equal(timeoutSecondsFromMinutes("1440"), 86_400);
  // An emptied box is not one second: it is still being typed.
  assert.equal(timeoutSecondsFromMinutes(""), null);
  assert.equal(timeoutSecondsFromMinutes("0"), null);
  assert.equal(timeoutSecondsFromMinutes("1441"), null);
  assert.equal(timeoutSecondsFromMinutes("abc"), null);
  // Leaving the box: empty is the default, out of range is clamped, garbage keeps the value.
  assert.equal(settleTimeoutMinutes("", 900), 300);
  assert.equal(settleTimeoutMinutes("2000", 900), 86_400);
  assert.equal(settleTimeoutMinutes("0", 900), 1);
  assert.equal(settleTimeoutMinutes("abc", 900), 900);
  assert.equal(settleTimeoutMinutes("10", 900), 600);
});

test("a time of another year names the year, one of this year does not", () => {
  const year = new Date().getFullYear();
  assert.match(formatDateTime(`${year - 1}-06-15T12:00:00Z`), new RegExp(`${year - 1}`));
  assert.doesNotMatch(formatDateTime(`${year}-06-15T12:00:00Z`), new RegExp(`${year}`));
});
