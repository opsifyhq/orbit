import { test } from "node:test";
import { execFileSync } from "node:child_process";
import assert from "node:assert/strict";

const chart = "deploy/helm/orbit";
function render(...overrides) {
  const values = ["prod.example", "gitops", "namespace"].flatMap(n => ["-f", chart + "/values-" + n + ".yaml"]);
  const output = execFileSync("helm", ["template", "orbit", chart, "-n", "tenant", "--kube-version", "1.30.0", ...values, ...overrides],
    { encoding: "utf8" });
  assert.ok(!/^kind: (Secret|PersistentVolumeClaim|RoleBinding|ClusterRole|Namespace)$|helm.sh\/hook|orbit-dev-token|^stringData:/m.test(output));
  const objects = new Map();
  for (const doc of output.split(/^---$/m).filter(d => d.trim())) {
    const key = doc.match(/^kind: (.+)$/m)[1] + "/" + doc.match(/^  name: (.+)$/m)[1];
    assert.ok(!objects.has(key), "duplicate desired object " + key);
    objects.set(key, doc.trim());
  }
  return objects;
}
function delta(live, next) {
  return [...new Set([...live.keys(), ...next.keys()])].filter(key=>live.get(key)!==next.get(key)).sort();
}

test("reference-only desired state has no churn, detects drift and scopes changes", () => {
  const first = render();
  assert.ok(first.size > 4);
  assert.deepEqual(delta(first, render()), []);
  assert.deepEqual(delta(first, render("--is-upgrade")), []);
  const key = "Deployment/orbit-web";
  const drift = new Map(first);
  drift.set(key, first.get(key).replace("replicas: 2", "replicas: 7"));
  assert.deepEqual(delta(drift, first), [key]);
  assert.deepEqual(delta(first, render("--set", "web.replicas=3")), [key]);
  const noEdge = render("--set", "ingress.enabled=false");
  assert.deepEqual(delta(first, noEdge), ["Ingress/orbit"]);
  assert.ok(!noEdge.has("Ingress/orbit"));
});
