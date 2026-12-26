import assert from "node:assert/strict";
import { test } from "node:test";

import type { WorkerProfile } from "./types.ts";
import { buildProfileBody, restartFieldsChanged, targetChange, valuesFromProfile } from "./worker-form.ts";

/** A stored profile. The API returns the keys of `resources` in alphabetical order. */
const stored = (patch: Record<string, unknown> = {}) =>
  ({
    id: "p1",
    name: "OpenCode worker",
    harnessKind: "opencode",
    target: "docker",
    executionDriver: "process",
    image: "ghcr.io/acme/orbit-worker-opencode",
    imageTag: "",
    authSecretName: "orbit-opencode-auth",
    agentScope: "all",
    agentIds: [],
    env: { LOG_LEVEL: "***" },
    envMappings: [{ envVar: "GH_TOKEN", connectionId: "c1", secretKey: null }],
    resources: {
      limits: { cpu: "2", memory: "4Gi" },
      requests: { cpu: "500m", memory: "1Gi" },
      workspace: { sizeLimit: "5Gi" },
    },
    replicas: 1,
    allowWebSearch: false,
    allowWebFetch: false,
    allowGlab: false,
    allowGh: false,
    nativeToolPermissions: {},
    tools: ["kubectl"],
    ...patch,
  }) as unknown as WorkerProfile;

test("an emptied harness secret is cleared, not left out of the update", () => {
  const profile = stored();
  const body = buildProfileBody({ ...valuesFromProfile(profile), authSecret: "" }, profile);
  // The API keeps what a PATCH leaves out; `undefined` disappears in JSON.
  assert.equal(JSON.parse(JSON.stringify(body)).authSecretName, null);
  assert.equal(buildProfileBody(valuesFromProfile(profile), profile).authSecretName, "orbit-opencode-auth");
});

test("only edits a worker reads at startup ask for a relaunch", () => {
  const profile = stored();
  const values = valuesFromProfile(profile);
  const changed = (patch: Partial<typeof values>, attached: string[] | null = []) =>
    restartFieldsChanged(profile, { ...values, ...patch }, attached);

  assert.equal(changed({}), false);
  assert.equal(changed({ name: "Renamed", allowGh: true }), false);
  // An older profile stored no sizes; the form shows the defaults for it.
  const older = stored({ resources: {} });
  assert.equal(restartFieldsChanged(older, valuesFromProfile(older), []), false);

  assert.equal(changed({ authSecret: "" }), true);
  assert.equal(changed({ cpuLimit: "4" }), true);
  assert.equal(changed({ tools: [] }), true);
  assert.equal(changed({ agentScope: "selected", agentIds: ["a1"] }), true);
  assert.equal(changed({ envMappings: [] }), true);

  // Attached sets load on their own: unknown is not a change, and their order says nothing.
  assert.equal(changed({}, null), false);
  assert.equal(changed({ envMappingIds: ["s2", "s1"] }, ["s1", "s2"]), false);
  assert.equal(changed({ envMappingIds: ["s1"] }, ["s1", "s2"]), true);
  assert.equal(restartFieldsChanged(null, values, null), false);
});

test("a setup that leaves Kubernetes has one replica again", () => {
  const values = valuesFromProfile(stored({ target: "kubernetes", replicas: 3 }));
  assert.equal({ ...values, ...targetChange("docker") }.replicas, "1");
  assert.deepEqual(targetChange("kubernetes"), { target: "kubernetes", driver: "process" });
});
