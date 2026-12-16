import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { artifactKindLabel, artifactState, formatBytes, readArtifact } from "./artifact.ts";

const fixture = (name: string) =>
  JSON.parse(
    readFileSync(
      new URL(`../../../crates/orbit-contracts/tests/fixtures/artifact-v1/${name}.json`, import.meta.url),
      "utf8",
    ),
  ) as { kind: string; version: number; content: Record<string, unknown> };

test("every kind the contract defines is read, from the contract's own examples", () => {
  for (const name of ["finding-set", "inventory", "report", "plan", "verification-result"]) {
    const { kind, version, content } = fixture(name);
    const read = readArtifact(kind, version, content);
    assert.equal(read?.kind, kind, name);
    assert.notEqual(artifactKindLabel(kind), kind, name);
  }
});

test("what cannot be read as its kind is not guessed at", () => {
  const { kind, content } = fixture("report");
  assert.equal(readArtifact(kind, 2, content), null);
  assert.equal(readArtifact("later_kind", 1, content), null);
  assert.equal(readArtifact("plan", 1, content), null);
  assert.equal(readArtifact(kind, 1, null), null);
  assert.equal(readArtifact(kind, 1, { title: "t", sections: [{ heading: "h" }] }), null);
  assert.equal(readArtifact("finding_set", 1, { findings: [{ id: "a", title: "t", severity: "worst" }] }), null);
  assert.equal(artifactKindLabel("later_kind"), "later_kind");
});

test("an artifact is stored, revoked, expired or changed", () => {
  assert.equal(artifactState({}), "stored");
  assert.equal(artifactState({}, true), "stored");
  assert.equal(artifactState({}, false), "changed");
  assert.equal(artifactState({ revokedAt: "2026-12-16T00:00:00Z" }, null), "revoked");
  assert.equal(artifactState({ expiredAt: "2026-12-16T00:00:00Z" }, null), "expired");
  // Revoked after it expired: that it is not to be used is what matters.
  assert.equal(
    artifactState({ expiredAt: "2026-12-16T00:00:00Z", revokedAt: "2026-12-17T00:00:00Z" }),
    "revoked",
  );
  assert.equal(formatBytes(900), "900 B");
  assert.equal(formatBytes(2048), "2.0 KB");
});
