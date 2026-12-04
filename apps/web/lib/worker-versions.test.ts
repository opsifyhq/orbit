import assert from "node:assert/strict";
import { test } from "node:test";

import { compareVersions, workerVersionState } from "./worker-versions.ts";

test("versions compare numerically, not as strings", () => {
  assert.equal(compareVersions("0.30.2", "0.34.0"), -1);
  assert.equal(compareVersions("0.10.0", "0.9.0"), 1);
  assert.equal(compareVersions("v0.34.0", "0.34.0"), 0);
  assert.equal(compareVersions("0.34.0-rc.1", "0.34.0"), -1);
});

test("a missing version is legacy and older versions are outdated", () => {
  assert.equal(workerVersionState(undefined, "0.34.0"), "legacy");
  assert.equal(workerVersionState("0.30.2", "0.34.0"), "outdated");
  assert.equal(workerVersionState("0.34.0", "0.34.0"), "current");
  assert.equal(workerVersionState("0.35.0", "0.34.0"), "newer");
});
