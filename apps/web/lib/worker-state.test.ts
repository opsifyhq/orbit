import assert from "node:assert/strict";
import test from "node:test";

import { workerState, workersWithoutLaunch } from "./worker-state.ts";

const NOW = Date.parse("2026-12-23T12:00:00Z");

test("a stopped worker is offline, not stale", () => {
  assert.equal(workerState({ live: true }, NOW), "live");
  assert.equal(workerState({ live: false }, NOW), "stale");
  assert.equal(workerState({ live: false, tokenRevokedAt: "2026-12-23T11:59:55Z" }, NOW), "offline");
  assert.equal(workerState({ live: false, tokenExpiresAt: "2026-12-23T11:59:55Z" }, NOW), "offline");
  assert.equal(workerState({ live: false, tokenExpiresAt: "2026-12-24T12:00:00Z" }, NOW), "stale");
});

test("a stopped worker is not listed as started by hand", () => {
  const running = { workerId: "w-running" };
  const stopped = { workerId: "w-stopped", tokenRevokedAt: "2026-12-23T11:59:55Z" };
  const byHand = { workerId: "w-hand", tokenRevokedAt: null };
  const outlived = { workerId: "w-outlived" };
  assert.deepEqual(
    workersWithoutLaunch(
      [running, stopped, byHand, outlived],
      [{ workerId: "w-running" }],
      [{ workerId: "w-running" }, { workerId: "w-stopped" }, { workerId: "w-outlived" }, { workerId: null }],
    ),
    [
      { worker: byHand, ended: false },
      { worker: outlived, ended: true },
    ],
  );
});
