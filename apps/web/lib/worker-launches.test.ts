import assert from "node:assert/strict";
import { test } from "node:test";

import {
  freshFailedLaunches,
  lastLaunchByProfile,
  launchErrorParts,
  launchesToReplace,
  pinnedTagState,
} from "./worker-launches.ts";

const NOW = Date.parse("2026-12-08T20:00:00Z");
const launch = (over: Partial<{ profileId: string; status: string; updatedAt: string; createdAt: string; archivedAt: string | null }>) => ({
  profileId: "p1",
  status: "failed",
  updatedAt: "2026-12-08T19:55:00Z",
  createdAt: "2026-12-08T19:55:00Z",
  archivedAt: null,
  ...over,
});

test("only recent, unarchived failures raise the alarm", () => {
  const fresh = launch({});
  const old = launch({ updatedAt: "2026-12-08T19:00:00Z" });
  const archived = launch({ archivedAt: "2026-12-08T19:58:00Z" });
  const running = launch({ status: "running" });
  assert.deepEqual(freshFailedLaunches([fresh, old, archived, running], NOW), [fresh]);
});

test("the last launch of a profile is its newest unarchived one", () => {
  const older = launch({ createdAt: "2026-12-08T18:00:00Z", status: "stopped" });
  const newer = launch({ createdAt: "2026-12-08T19:00:00Z" });
  const archived = launch({ createdAt: "2026-12-08T19:30:00Z", archivedAt: "2026-12-08T19:31:00Z" });
  const other = launch({ profileId: "p2", status: "running" });
  const latest = lastLaunchByProfile([older, archived, newer, other]);
  assert.equal(latest.get("p1"), newer);
  assert.equal(latest.get("p2"), other);
});

test("a wrapped launcher error becomes one sentence with the tool output as detail", () => {
  const parts = launchErrorParts(
    'worker launcher returned 502 Bad Gateway: {"error":"kubectl create failed: error: dial tcp [::1]:8080: connect: connection refused; turn validation off with --validate=false"}',
  );
  assert.equal(
    parts.summary,
    "The launcher could not start this worker: kubectl create failed. The service it called refused the connection.",
  );
  assert.match(parts.detail ?? "", /^kubectl create failed: error: dial tcp/);
  assert.equal(parts.launcherUnreachable, false);
});

test("an unreachable launcher points at starting by hand", () => {
  const parts = launchErrorParts("worker launcher request failed: error sending request");
  assert.equal(parts.launcherUnreachable, true);
  assert.match(parts.summary, /Start this worker by hand/);
});

test("an error the launcher did not wrap is shown as it is", () => {
  assert.deepEqual(launchErrorParts("image pull failed"), { summary: "image pull failed", launcherUnreachable: false });
  const text = launchErrorParts("worker launcher returned 500 Internal Server Error: out of capacity");
  assert.equal(text.summary, "The launcher could not start this worker.");
  assert.equal(text.detail, "out of capacity");
});

test("only a tag that reads as an older version is behind the platform", () => {
  assert.equal(pinnedTagState("", "0.37.0"), "follows");
  assert.equal(pinnedTagState("0.37.0", "0.37.0"), "current");
  assert.equal(pinnedTagState("v0.36.1", "0.37.0"), "older");
  assert.equal(pinnedTagState("0.38.0", "0.37.0"), "newer");
  assert.equal(pinnedTagState("latest", "0.37.0"), "other");
  assert.equal(pinnedTagState("main-abc123", "0.37.0"), "other");
  assert.equal(pinnedTagState("0.36.0", undefined), "other");
  // #706: a tag pinned by digest is compared by its version.
  assert.equal(pinnedTagState(`0.37.0@sha256:${"a".repeat(64)}`, "0.37.0"), "current");
  assert.equal(pinnedTagState(`0.36.0@sha256:${"a".repeat(64)}`, "0.37.0"), "older");
});

test("a relaunch leaves a worker alone that runs one step", () => {
  const setup = [
    { id: 1, profileId: "p1", status: "running", singleExecution: false },
    { id: 2, profileId: "p1", status: "running", singleExecution: true },
    { id: 3, profileId: "p1", status: "stopped", singleExecution: false },
    { id: 4, profileId: "p2", status: "running", singleExecution: false },
  ];
  assert.deepEqual(launchesToReplace(setup, "p1").map((launch) => launch.id), [1]);
});
