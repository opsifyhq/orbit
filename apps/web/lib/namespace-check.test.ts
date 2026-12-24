import assert from "node:assert/strict";
import { test } from "node:test";
import { deploymentName, namespaceCheck } from "./namespace-check.ts";

const config = { defaultNamespace: "demo", allowedResources: ["pods", "deployments", "events"] };
const reader = { config, scopes: ["deployments.get", "pods.list", "events.list"], status: "active", hasCredential: true, connectorSlug: "kubernetes" };

test("namespace preview follows explicit scopes and optional logs", () => {
  assert.deepEqual(namespaceCheck(reader), { namespaces: ["demo"], problems: [], logs: false });
  assert.deepEqual(namespaceCheck({ ...reader, config: { ...config, namespaces: ["other"] } }).namespaces, ["other"]);
  assert.ok(namespaceCheck({ ...reader, scopes: [...reader.scopes, "pods.revision_signals"], config: { ...config, allowedResources: [...config.allowedResources, "pods/log"] } }).logs);
});

test("unknown, broad, incomplete and inactive readers cannot pass", () => {
  for (const change of [
    { config: null }, { status: "error" }, { hasCredential: false }, { connectorSlug: "gitlab" },
    { config: { ...config, namespaces: ["demo", "*"] } }, { config: { ...config, namespaces: 1 } },
    { config: { ...config, allowedResources: ["*"] } }, { config: { ...config, allowedResources: ["pods"] } },
    { scopes: ["pods.list"] }, ...["deployments.restart", "secrets.get", "pods.exec", "pods.logs", "pods.revision_signals", "unknown"].map((extra) => ({ scopes: [...reader.scopes, extra] })),
  ]) assert.ok(namespaceCheck({ ...reader, ...change }).problems.length);
});

test("a Deployment is a name, never a path", () => {
  assert.ok(deploymentName("api-v2.test"));
  for (const name of ["", "apps/api", "a..b", "api.", "-a", "foo bar", "a".repeat(254)]) assert.ok(!deploymentName(name));
});
