import { test } from "node:test";
import { execFileSync } from "node:child_process";
import assert from "node:assert/strict";

test("release test reuses the pinned web image without application credentials", () => {
  const digest = "sha256:" + "1".repeat(64);
  const out = execFileSync("helm", ["template", "orbit", "deploy/helm/orbit",
    "-f", "deploy/helm/orbit/values-namespace.yaml", "--set", [
      "releaseTest.enabled=true", "ingress.enabled=false", "networkPolicy.enabled=true",
      "monitoring.port=9090", "web.digest=" + digest, "imagePullSecrets[0].name=pull",
      "nodeSelector.pool=test", "caCertificates.enabled=true", "caCertificates.secretName=public",
    ].join(",")], {encoding:"utf8"});
  const pod = out.split(/^---$/m).find(d=>/^kind: Pod$/m.test(d));
  for (const field of ["helm.sh/hook: test","hook-succeeded,hook-failed","automountServiceAccountToken: false",
    "activeDeadlineSeconds: 60","readOnlyRootFilesystem: true","allowPrivilegeEscalation: false",
    "pool: test","name: pull","secretName: public","limits:", "requests:", "@" + digest]) {
    assert.ok(pod.includes(field),field);
  }
  assert.ok(!/secretKeyRef|dev-token|worker-token|master-key/.test(pod));
  assert.ok(out.includes("name: orbit-release-test"));
});
