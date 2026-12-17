import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";

function render(settings, ...extra) {
  return spawnSync("helm", ["template", "orbit", "deploy/helm/orbit", "-n", "tenant",
    "-f", "deploy/helm/orbit/values-namespace.yaml", "--set", "ingress.enabled=false," + settings,
    ...extra], {encoding:"utf8"});
}

test("discovery is optional and annotations do not forward bearer tokens", () => {
  const off = render("monitoring.port=9090");
  assert.equal(off.status, 0, off.stderr);
  assert.ok(!/ServiceMonitor|prometheus.io\/scrape/.test(off.stdout));
  const annotations = render("monitoring.port=9090,monitoring.annotations=true");
  assert.equal(annotations.status, 0, annotations.stderr);
  assert.equal(annotations.stdout.split('prometheus.io/port: "9090"').length, 3);
  assert.match(render("monitoring.annotations=true,monitoring.token.existingSecret=probe").stderr, /cannot send/);
});

test("namespace discovery requires a preinstalled ServiceMonitor API and local Secret reference", () => {
  const flags = "monitoring.serviceMonitor.enabled=true,monitoring.token.existingSecret=probe,monitoring.port=9090";
  const api = "monitoring.coreos.com/v1/ServiceMonitor";
  const absent = render(flags);
  assert.notEqual(absent.status, 0);
  assert.ok(absent.stderr.includes(api));
  const present = render(flags, "--api-versions", api, "--show-only", "templates/servicemonitor.yaml");
  assert.equal(present.status, 0, present.stderr);
  assert.match(present.stdout, /namespace: tenant/);
  assert.match(present.stdout, /matchNames:\s+- tenant/);
  assert.match(present.stdout, /port: metrics\s+path: \/metrics/);
  assert.match(present.stdout, /credentials:\s+name: probe\s+key: token/);
});
