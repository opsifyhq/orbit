import { test } from "node:test";
import { execFileSync } from "node:child_process";
import assert from "node:assert/strict";

test("the sizing overlays leave launch authority disabled and bound scratch space", () => {
  for (const [name, slots, limit] of [["small",1,2],["standard",2,3],["production",2,4]]) {
    const out = execFileSync("helm", ["template", "orbit", "deploy/helm/orbit",
      "-f", "deploy/helm/profiles/" + name + ".yaml", "-f", "deploy/helm/orbit/values-namespace.yaml",
      "--set", "worker.enabled=true,worker.token=fixture,ingress.enabled=false"], { encoding: "utf8" });
    assert.ok(!out.includes("kind: RoleBinding"));
    const worker = out.split(/^---$/m).find(d => d.includes("kind: Deployment") && d.includes("name: orbit-worker"));
    assert.ok(worker.includes("ephemeral-storage: " + limit + "Gi"));
    assert.equal(worker.match(/ORBIT_WORKER_CONCURRENCY\s+value: "(\d+)"/)?.[1], String(slots));
  }
});
