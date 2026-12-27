import assert from "node:assert/strict";
import { test } from "node:test";

import {
  EMPTY_DRAFT,
  draftFrom,
  draftIssues,
  endpointLabel,
  isOrbitManagedProvider,
  parseModels,
  probeBody,
  PROVIDER_STATUS,
  catalogDiff,
  explainTestError,
  fieldOfPath,
  providerState,
  storedTest,
  renderConfig,
  sectionOfPath,
} from "./provider-meta.ts";

const stored = {
  id: "p1",
  name: "Gateway",
  kind: "openai_compatible",
  enabled: true,
  hasCredential: true,
  config: {
    baseUrl: "https://gw.example.com/v1",
    model: "qwen3",
    headers: { "x-team": "a" },
    requestParams: { temperature: 0.2 },
    compat: { chatCompletions: true, tools: true, streaming: false, embeddings: true },
    contextWindow: 128000,
  },
};

test("a stored provider round-trips through the draft without losing hidden fields", () => {
  const draft = draftFrom(stored);
  assert.equal(draft.baseUrl, "https://gw.example.com/v1");
  assert.equal(draft.tools, true);
  assert.equal(draft.streaming, false);
  assert.equal(draft.contextWindow, "128000");
  assert.equal(draft.credential, "", "credentials are write-only");
  const config = renderConfig({ ...draft, model: "llama", vision: true }, stored.config);
  assert.equal(config.model, "llama");
  assert.deepEqual(config.headers, { "x-team": "a" });
  assert.deepEqual(config.requestParams, { temperature: 0.2 });
  const compat = config.compat as Record<string, boolean>;
  assert.equal(compat.vision, true);
  assert.equal(compat.embeddings, true, "flags the form does not show are kept");
});

test("a new endpoint gets the request shape the API expects", () => {
  const config = renderConfig({ ...EMPTY_DRAFT, name: "x", baseUrl: "https://a.example/v1/", model: "m" });
  assert.equal(config.baseUrl, "https://a.example/v1");
  assert.equal(renderConfig({ ...EMPTY_DRAFT, name: "x", baseUrl: "https://a.example/v1//", model: "m" }).baseUrl, "https://a.example/v1");
  assert.deepEqual(config.headers, {});
  assert.equal((config.compat as Record<string, boolean>).chatCompletions, true);
  assert.equal("settings" in config, false, "no empty catalog on create");
  const withCatalog = renderConfig({ ...EMPTY_DRAFT, name: "x", baseUrl: "https://a.example/v1", model: "m", models: ["m", "n"] });
  assert.deepEqual(withCatalog.settings, { models: ["m", "n"] });
});

test("an edit always sends the catalog, so clearing it sticks, and keeps other settings", () => {
  const existing = { ...stored.config, settings: { models: ["a"], note: "kept" } };
  const config = renderConfig({ ...draftFrom({ ...stored, config: existing }), models: [] }, existing);
  assert.deepEqual(config.settings, { models: [], note: "kept" });
});

test("Anthropic defaults its base URL; harness-managed stores the catalog in settings", () => {
  assert.equal(renderConfig({ ...EMPTY_DRAFT, kind: "anthropic" }).baseUrl, "https://api.anthropic.com/v1");
  const harness = renderConfig({ ...EMPTY_DRAFT, kind: "harness_managed", models: ["a", "b"] });
  assert.deepEqual(harness.settings, { models: ["a", "b"] });
  assert.equal(harness.harness, "opencode");
  assert.equal(endpointLabel({ kind: "harness_managed", config: harness }), "OpenCode · opencode-go");
  assert.equal(endpointLabel({ kind: "anthropic", config: { model: "c" } }), "https://api.anthropic.com/v1");
});

test("parseModels splits on commas and new lines and drops duplicates", () => {
  assert.deepEqual(parseModels("a, b\nc,, a "), ["a", "b", "c"]);
});

test("draftIssues names what blocks a save", () => {
  const issues = draftIssues({ ...EMPTY_DRAFT, contextWindow: "1.5" }).map((issue) => issue.message);
  assert.ok(issues.includes("Enter a name."));
  assert.ok(issues.includes("Enter the base URL."));
  assert.ok(issues.includes("Context window must be a whole number of tokens."));
  assert.ok(issues.includes("Choose a default model. Import model list can fill the choices."));
  assert.ok(
    draftIssues({ ...EMPTY_DRAFT, name: "a", kind: "anthropic", model: "c", contextWindow: "64" })
      .map((issue) => issue.message)
      .includes("Context window must be at least 128 tokens."),
  );
  const azure = draftIssues({ ...EMPTY_DRAFT, name: "a", model: "m", baseUrl: "https://YOUR-RESOURCE.openai.azure.com/openai/v1" });
  assert.equal(azure.length, 1);
  assert.deepEqual(draftIssues({ ...EMPTY_DRAFT, name: "a", kind: "anthropic", model: "claude" }), []);
  assert.deepEqual(draftIssues({ ...EMPTY_DRAFT, name: "a", kind: "harness_managed" }), [], "harness default is fine");
});

test("probeBody discovers models when none is set", () => {
  const body = probeBody({ ...EMPTY_DRAFT, baseUrl: "https://a.example/v1", credential: " key " });
  assert.equal(body.config.model, "discover");
  assert.equal(body.credential, "key");
});

test("providerState: enabled is not healthy until a test says so", () => {
  const failed = { at: "2026-12-08T10:00:00Z", ok: false, latencyMs: 0, modelCount: 0, error: "endpoint refused (dns)" };
  const passed = { at: "2026-12-08T10:00:00Z", ok: true, latencyMs: 12, modelCount: 3 };
  const endpoint = { enabled: true, kind: "openai_compatible" };
  assert.equal(providerState({ ...endpoint, lastTest: null }), "untested");
  assert.equal(providerState({ ...endpoint, lastTest: passed }), "reachable");
  assert.equal(providerState({ ...endpoint, lastTest: failed }), "failing");
  assert.equal(providerState({ ...endpoint, enabled: false, lastTest: failed }), "disabled");
  assert.equal(providerState({ enabled: true, kind: "harness_managed" }), "harness", "ORBIT cannot test it");
  assert.equal(PROVIDER_STATUS.untested.tone, "neutral");
  assert.equal(PROVIDER_STATUS.harness.tone, "neutral");
  assert.equal(storedTest({ lastTest: passed })?.latencyMs, 12);
  assert.equal(storedTest({ lastTest: null }), null);
});

test("draftIssues names the field each problem belongs to", () => {
  const issues = draftIssues({ ...EMPTY_DRAFT, contextWindow: "x" });
  assert.deepEqual(
    issues.map((issue) => issue.field),
    ["name", "baseUrl", "model", "contextWindow"],
  );
  // The API names config fields without a `config.` prefix (validate_provider_config).
  assert.equal(fieldOfPath("baseUrl"), "baseUrl");
  assert.equal(fieldOfPath("settings.models"), undefined);
});

test("server issue paths land on the field and section that show them", () => {
  for (const [path, field, section] of [
    ["baseUrl", "baseUrl", "connection"],
    ["config.baseUrl", "baseUrl", "connection"],
    ["model", "model", "models"],
    ["contextWindow", "contextWindow", "limits"],
    ["maxOutputTokens", "maxOutputTokens", "limits"],
    ["provider", "harnessProvider", "connection"],
    ["harness", "harnessKind", "connection"],
    ["credential", "credential", "connection"],
    ["name", "name", "connection"],
    ["settings.models", undefined, "models"],
    ["compat", undefined, "limits"],
    ["config", undefined, "connection"],
    ["kind", undefined, "type"],
  ] as const) {
    assert.equal(fieldOfPath(path), field, path);
    assert.equal(sectionOfPath(path), section, path);
  }
  // A prefix match never reaches into a longer name.
  assert.equal(fieldOfPath("modelsEndpoint"), undefined);
});

test("an edit drops a cleared limit instead of keeping the stored one", () => {
  const config = renderConfig({ ...draftFrom(stored), contextWindow: "", maxOutputTokens: "" }, {
    ...stored.config,
    maxOutputTokens: 4096,
  });
  const sent = JSON.parse(JSON.stringify(config));
  assert.equal("contextWindow" in sent, false);
  assert.equal("maxOutputTokens" in sent, false);
  assert.equal(renderConfig({ ...draftFrom(stored), contextWindow: "64000" }, stored.config).contextWindow, 64000);
});

test("an Anthropic provider stored without a base URL keeps none when the field stays empty", () => {
  const anthropic = { ...stored, kind: "anthropic", config: { model: "claude", contextWindow: 200000 } };
  const sent = JSON.parse(JSON.stringify(renderConfig({ ...draftFrom(anthropic), name: "Renamed" }, anthropic.config)));
  assert.equal("baseUrl" in sent, false);
  // A stored URL that is cleared falls back to the default, as on create.
  const custom = { ...anthropic, config: { ...anthropic.config, baseUrl: "https://proxy.example.test/v1" } };
  assert.equal(renderConfig({ ...draftFrom(custom), baseUrl: "" }, custom.config).baseUrl, "https://api.anthropic.com/v1");
});

test("explainTestError says what to check", () => {
  assert.match(explainTestError("endpoint refused (dns)").message, /does not resolve/);
  assert.match(explainTestError("endpoint returned status 401").message, /rejected the credential/);
  assert.match(explainTestError("request failed (timeout)").message, /10 seconds/);
  // Allowlist mode: a plain sentence, not the raw category.
  const notListed = explainTestError("endpoint refused (not_listed)");
  assert.match(notListed.message, /allowed list/);
  assert.match(notListed.check ?? "", /add the host/);
  assert.doesNotMatch(`${notListed.message} ${notListed.check}`, /not_listed|ORBIT_/);
  assert.equal(explainTestError("something new").message, "something new");
  assert.equal(explainTestError(null).message, "The endpoint did not answer.");
});

test("catalogDiff counts what an import changes and whether the default survives", () => {
  assert.deepEqual(catalogDiff(["a", "b"], ["b", "c", "d"], "a"), {
    added: 2,
    removed: 1,
    unchanged: false,
    keepsDefault: false,
    nextDefault: "b",
  });
  assert.equal(catalogDiff(["a"], ["a"], "a").unchanged, true);
  assert.equal(catalogDiff([], ["a"], "").nextDefault, "");
});

test("every non-harness provider kind is ORBIT-managed", () => {
  assert.equal(isOrbitManagedProvider("openai_compatible"), true);
  assert.equal(isOrbitManagedProvider("anthropic"), true);
  assert.equal(isOrbitManagedProvider("a_future_kind"), true);
  assert.equal(isOrbitManagedProvider("harness_managed"), false);
});
