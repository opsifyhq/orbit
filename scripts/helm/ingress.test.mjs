import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";

const chart = "deploy/helm/orbit";
function render(override = "") {
  return spawnSync("helm", ["template", "edge", chart, "-f", chart + "/values-prod.example.yaml",
    "-f", chart + "/values-namespace.yaml", "--show-only", "templates/ingress.yaml",
    ...(override ? ["--set", override] : [])], { encoding: "utf8" });
}

test("OIDC ingress serves the root and proxies browser traffic through web", () => {
  const result = render();
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /path: \/api\s+pathType: Prefix\s+backend:\s+service:\s+name: edge-orbit-web/);
  assert.doesNotMatch(result.stdout, /metrics|worker|launcher|postgresql|nats|\/mcp/);
  const optional = render("mcp.enabled=true,mcp.ingress=true");
  assert.equal(optional.status, 0, optional.stderr);
  assert.match(optional.stdout, /path: \/mcp\s+pathType: Exact/);
});

test("reject ambiguous ingress and OIDC settings", () => {
  for (const [value, field] of [
    ["platform.publicBaseUrl=https://orbit.example.com/app", "publicBaseUrl"],
    ["ingress.host=other.example.com", "publicBaseUrl"],
    ["ingress.path=/app", "path"],
    ["ingress.tls.enabled=false", "tls.enabled"],
    ["ingress.tls.secretName=", "secretName"],
    ["auth.oidc.redirectUri=https://old.example.com/auth/callback", "redirectUri"],
    ["platform.corsOrigins=*", "corsOrigins"],
    ["mcp.ingress=true", "mcp.ingress"],
  ]) {
    const result = render(value);
    assert.notEqual(result.status, 0, value);
    assert.ok(result.stderr.includes(field), result.stderr);
  }
});

// ingress-nginx refuses a body over 1 MiB by default. The API takes 2 MiB
// (platform.bodyLimitBytes) and answers a longer one itself.
test("the ingress lets every body through that the API accepts", () => {
  for (const values of ["values.yaml", "values-prod.example.yaml", "values-offline.example.yaml"]) {
    const result = spawnSync("helm", ["template", "edge", chart, "--kube-version", "1.30.0", "-f", chart + "/" + values,
      "--set", "auth.acknowledgeInsecureDev=true,postgresql.password=fixture",
      "--show-only", "templates/ingress.yaml"], { encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /proxy-body-size: "4m"/, values);
  }
});
