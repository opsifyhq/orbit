import assert from "node:assert/strict";
import { test } from "node:test";

import {
  agentScopeIssue,
  authSecretIssue,
  convertAmount,
  driverIssue,
  envMappingIssues,
  fieldForServerIssue,
  imageIssue,
  joinQuantity,
  matchingPreset,
  parseCpuMillis,
  parseMemoryBytes,
  RESOURCE_PRESETS,
  resourceIssues,
  splitQuantity,
  tagIssue,
  toolRuleIssues,
  toolRulesBody,
  toolRulesFrom,
} from "./worker-profile-validation.ts";

test("CPU quantities follow the API's parser", () => {
  assert.equal(parseCpuMillis("250m"), 250);
  assert.equal(parseCpuMillis("1"), 1000);
  assert.equal(parseCpuMillis("0.5"), 500);
  assert.equal(parseCpuMillis(" 2 "), 2000);
  for (const bad of ["", "0", "0m", "-1", "1.5m", "abc", "1 core", "1Gi"]) {
    assert.equal(parseCpuMillis(bad), null, bad);
  }
});

test("memory quantities are whole numbers with an optional unit", () => {
  assert.equal(parseMemoryBytes("256Mi"), 256 * 1024 ** 2);
  assert.equal(parseMemoryBytes("1Gi"), 1024 ** 3);
  assert.equal(parseMemoryBytes("1G"), 1000 ** 3);
  assert.equal(parseMemoryBytes("1024"), 1024);
  for (const bad of ["", "1.5Gi", "Gi", "1 Gi", "1gb", "-1Mi"]) {
    assert.equal(parseMemoryBytes(bad), null, bad);
  }
});

test("quantities split into amount and unit and join back", () => {
  assert.deepEqual(splitQuantity("250m", "cpu"), { amount: "250", unit: "m" });
  assert.deepEqual(splitQuantity("2", "cpu"), { amount: "2", unit: "" });
  assert.deepEqual(splitQuantity("512Mi", "memory"), { amount: "512", unit: "Mi" });
  assert.deepEqual(splitQuantity("1G", "memory"), { amount: "1", unit: "G" });
  assert.equal(joinQuantity("4", "Gi"), "4Gi");
  assert.equal(convertAmount("2048", "Mi", "Gi", "memory"), "2");
  assert.equal(convertAmount("1500", "Mi", "Gi", "memory"), "1500");
  assert.equal(convertAmount("2", "Gi", "Mi", "memory"), "2048");
  assert.equal(convertAmount("500", "m", "", "cpu"), "0.5");
  assert.equal(convertAmount("1.5", "", "m", "cpu"), "1500");
  assert.equal(convertAmount("", "m", "", "cpu"), "");
  assert.equal(joinQuantity(" ", "Gi"), "");
});

test("resource issues name the field and compare requests with limits", () => {
  const ok = RESOURCE_PRESETS[0].values;
  assert.deepEqual(resourceIssues(ok), []);
  assert.deepEqual(resourceIssues({ ...ok, cpuRequest: "", memoryLimit: "" }), []);
  assert.deepEqual(
    resourceIssues({ ...ok, cpuLimit: "abc" }).map((issue) => issue.field),
    ["cpuLimit"],
  );
  assert.deepEqual(
    resourceIssues({ ...ok, cpuRequest: "2", cpuLimit: "500m", memoryRequest: "2Gi", memoryLimit: "1Gi" }).map(
      (issue) => issue.field,
    ),
    ["cpuRequest", "memoryRequest"],
  );
});

test("presets are valid and recognised in any equivalent spelling", () => {
  for (const preset of RESOURCE_PRESETS) {
    assert.deepEqual(resourceIssues(preset.values), [], preset.id);
    assert.equal(matchingPreset(preset.values), preset.id);
  }
  assert.equal(matchingPreset({ ...RESOURCE_PRESETS[0].values, cpuLimit: "1000m" }), "small");
  assert.equal(matchingPreset({ ...RESOURCE_PRESETS[0].values, cpuLimit: "3" }), null);
});

test("environment rows need a valid unique name and a source", () => {
  const result = envMappingIssues([
    { envVar: "GH_TOKEN", source: "connection", connectionId: "c1", secretKey: "" },
    { envVar: "1BAD", source: "connection", connectionId: "c1", secretKey: "" },
    { envVar: "GH_TOKEN", source: "secret", connectionId: "", secretKey: "" },
    { envVar: "", source: "secret", connectionId: "", secretKey: "db/password" },
  ]);
  assert.equal(result.count, 3);
  assert.deepEqual(result.rows[0], {});
  assert.ok(result.rows[1].envVar);
  assert.ok(result.rows[2].envVar);
  assert.ok(result.rows[2].source);
  assert.ok(result.rows[3].envVar);
  assert.equal(result.rows[3].source, undefined);
});

test("auth secret names are DNS labels", () => {
  assert.equal(authSecretIssue(""), null);
  assert.equal(authSecretIssue("orbit-opencode-auth"), null);
  assert.ok(authSecretIssue("Orbit-Auth"));
  assert.ok(authSecretIssue("-auth"));
  assert.ok(authSecretIssue("a".repeat(64)));
});

test("images are repositories without a tag", () => {
  for (const ok of ["", "ghcr.io/acme/worker", "registry.example.test:5000/orbit/orbit-worker", "worker", "orbit.example.test/orbit-worker"]) {
    assert.equal(imageIssue(ok), null, ok);
  }
  for (const bad of ["ghcr.io/acme/worker:1.0", "acme/worker@sha256:abc", "https://ghcr.io/acme", "Acme/Worker", "a b"]) {
    assert.ok(imageIssue(bad), bad);
  }
  assert.equal(tagIssue("0.37.0"), null);
  assert.ok(tagIssue("v1 beta"));
  assert.ok(tagIssue(".hidden"));
  // #706: a tag pinned by digest, as a disconnected site sets it from its bundle.
  assert.equal(tagIssue(`0.37.0@sha256:${"a".repeat(64)}`), null);
  assert.ok(tagIssue("0.37.0@sha256:abc"));
  assert.ok(tagIssue(`0.37.0@sha512:${"a".repeat(64)}`));
  assert.ok(tagIssue(`0.37.0@sha256:${"a".repeat(64)}@x`));
});

test("Kubernetes cannot use the per-execution Docker driver", () => {
  assert.ok(driverIssue("kubernetes", "docker"));
  assert.equal(driverIssue("kubernetes", "process"), null);
  assert.equal(driverIssue("docker", "docker"), null);
});

test("tool rules round-trip and drop unknown decisions", () => {
  const rules = toolRulesFrom({ bash: "deny", edit: "ask", weird: "maybe", read: "allow", lsp: "allow" });
  assert.deepEqual(toolRuleIssues([{ tool: "websearch", decision: "allow", custom: true }]), [
    "Use the web search switch above; a rule for websearch is ignored.",
  ]);
  assert.deepEqual(rules, [
    { tool: "bash", decision: "deny" },
    { tool: "edit", decision: "ask" },
    { tool: "read", decision: "allow" },
    { tool: "lsp", decision: "allow", custom: true },
  ]);
  assert.deepEqual(toolRulesBody([...rules, { tool: " ", decision: "allow" }]), {
    bash: "deny",
    edit: "ask",
    read: "allow",
    lsp: "allow",
  });
  assert.deepEqual(toolRulesFrom(null), []);
  assert.deepEqual(toolRulesFrom(["bash"]), []);
  assert.deepEqual(toolRuleIssues([{ tool: "x", decision: "allow" }, { tool: "x", decision: "deny" }, { tool: "", decision: "ask" }]), [
    undefined,
    "This tool already has a rule.",
    "Name the tool.",
  ]);
});

test("a custom rule may not name a built-in tool", () => {
  assert.deepEqual(
    toolRuleIssues([
      { tool: "bash", decision: "ask", custom: true },
      { tool: "bash", decision: "deny" },
    ]),
    ["bash has its own row above.", undefined],
  );
});

test("selected agents need at least one agent", () => {
  assert.match(agentScopeIssue("selected", []) ?? "", /at least one agent/);
  assert.equal(agentScopeIssue("selected", ["a1"]), null);
  // "All agents" ignores a leftover selection.
  assert.equal(agentScopeIssue("all", []), null);
  // The API refuses an empty selection at `agentIds`; the error lands on the agent list.
  assert.equal(fieldForServerIssue({ path: "agentIds", message: "select at least one agent" }), "agents");
});

test("server issues map to form fields", () => {
  assert.equal(
    fieldForServerIssue({ path: "resources", message: "resources.limits.memory must be a memory quantity" }),
    "memoryLimit",
  );
  assert.equal(
    fieldForServerIssue({ path: "resources", message: "resources.requests.cpu must not exceed limits.cpu" }),
    "cpuRequest",
  );
  assert.equal(fieldForServerIssue({ path: "authSecretName", message: "not allowed" }), "authSecret");
  assert.equal(fieldForServerIssue({ path: "env.FOO", message: "x" }), "envMappings");
  assert.equal(fieldForServerIssue({ path: "somethingElse", message: "x" }), null);
});
