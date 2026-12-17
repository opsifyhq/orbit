import { test } from "node:test";
import { spawnSync } from "node:child_process";
import assert from "node:assert/strict";

test("the API budget preserves a serving replica and allows maintenance", () => {
  for (const [replicas, min, valid] of [[1,1,false],[2,0,false],[2,2,false],[2,3,false],[2,1,true],[3,2,true]]) {
    const result = spawnSync("helm", ["template", "orbit", "deploy/helm/orbit", "--set",
      "ingress.enabled=false,api.podDisruptionBudget.enabled=true,api.replicas=" + replicas +
      ",api.podDisruptionBudget.minAvailable=" + min, "--show-only", "templates/pdb.yaml"], {encoding:"utf8"});
    if (valid) {
      assert.equal(result.status, 0, result.stderr);
      assert.match(result.stdout, /matchLabels:[\s\S]*app.kubernetes.io\/instance: orbit[\s\S]*app.kubernetes.io\/component: api/);
      assert.ok(result.stdout.includes("minAvailable: " + min));
    } else {
      assert.notEqual(result.status, 0);
      assert.match(result.stderr, /podDisruptionBudget.minAvailable/);
    }
  }
});
