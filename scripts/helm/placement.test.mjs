import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";

const chart = "deploy/helm/orbit";
const placement = {
  nodeSelector: { "example.org/pool": "isolated" },
  tolerations: [{ key: "dedicated", operator: "Exists" }],
  affinity: { nodeAffinity: { requiredDuringSchedulingIgnoredDuringExecution: {
    nodeSelectorTerms: [{ matchExpressions: [{ key: "example.org/pool", operator: "Exists" }] }],
  } } },
  topologySpreadConstraints: [{ maxSkew: 1, topologyKey: "kubernetes.io/hostname", whenUnsatisfiable: "DoNotSchedule" }],
};
function render(input) {
  return spawnSync("helm", ["template", "orbit", chart, "--kube-version", "1.30.0",
    "--set", "ingress.enabled=false", "-f", "-"], { input: JSON.stringify(input), encoding: "utf8" });
}

test("all fixed workloads share placement, including storage and init containers", () => {
  const result = render({ ...placement, launcher: { enabled: false }, mcp: { enabled: true },
    ...Object.fromEntries(["worker", "piWorker", "opencodeWorker"].map(key =>
      [key, { enabled: true, token: "fixture" }])) });
  assert.equal(result.status, 0, result.stderr);
  const deployments = result.stdout.split(/^---$/m).filter(obj => /^kind: Deployment$/m.test(obj));
  assert.equal(deployments.length, 8);
  for (const deployment of deployments) {
    for (const field of Object.keys(placement)) {
      assert.equal(deployment.split("\n      " + field + ":").length, 2, field);
    }
    assert.ok(deployment.includes("example.org/pool: isolated"));
  }
});

test("do not silently exempt generated Jobs from mandatory placement", () => {
  for (const [key, value] of Object.entries(placement)) {
    const result = render({ [key]: value });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /generated Jobs/);
  }
});
