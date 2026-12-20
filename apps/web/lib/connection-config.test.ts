import assert from "node:assert/strict";
import { test } from "node:test";

import { applyUrl, connectionSectionOfPath, setConfigField, urlFromConfig } from "./connection-config.ts";

test("sets only the changed key and coerces by schema type", () => {
  const text = JSON.stringify({ url: "https://example.com", retries: 1, enabled: false }, null, 2);
  const number = setConfigField(text, "retries", "5", { type: "integer" });
  assert.equal(number.error, undefined);
  assert.deepEqual(JSON.parse(number.configText), {
    url: "https://example.com",
    retries: 5,
    enabled: false,
  });

  const boolean = setConfigField(number.configText, "enabled", "true", { type: "boolean" });
  assert.deepEqual(JSON.parse(boolean.configText), {
    url: "https://example.com",
    retries: 5,
    enabled: true,
  });

  const object = setConfigField(boolean.configText, "options", '{"timeout":30}', { type: "object" });
  assert.deepEqual(JSON.parse(object.configText), {
    url: "https://example.com",
    retries: 5,
    enabled: true,
    options: { timeout: 30 },
  });
});

test("invalid raw JSON leaves the config text untouched and reports an error", () => {
  const text = '{ "url": "https://example.com", "broken": ';
  const result = setConfigField(text, "token", "abc");
  assert.equal(result.configText, text);
  assert.match(result.error ?? "", /valid JSON/);
});

test("a non-object config is rejected instead of being replaced", () => {
  const result = setConfigField("[1, 2]", "url", "https://example.com");
  assert.equal(result.configText, "[1, 2]");
  assert.match(result.error ?? "", /JSON object/);
});

test("clearing a field removes only that key", () => {
  const result = setConfigField('{"a":1,"b":2}', "a", "");
  assert.deepEqual(JSON.parse(result.configText), { b: 2 });
});

test("the GitLab URL field shows the API host and changes the config only when edited", () => {
  const split = { baseUrl: "https://gitlab.example.test/api/v4", cloneBaseUrl: "https://git.example.test" };
  const start = urlFromConfig("gitlab", split);
  assert.equal(start, "https://gitlab.example.test");
  // Untouched: a split clone host and the API base stay as stored.
  assert.deepEqual(applyUrl("gitlab", split, start, start), split);
  assert.deepEqual(applyUrl("gitlab", split, "https://gitlab.example.test/", start), split);
  // Edited: the API base follows; a different clone host is left alone.
  assert.deepEqual(applyUrl("gitlab", split, "https://gitlab2.example.test", start), {
    baseUrl: "https://gitlab2.example.test/api/v4",
    cloneBaseUrl: "https://git.example.test",
  });

  // A connection without cloneBaseUrl never gets one added.
  const apiOnly = { baseUrl: "https://gitlab.example.test/api/v4" };
  assert.deepEqual(applyUrl("gitlab", apiOnly, "https://gitlab.example.test", "https://gitlab.example.test"), apiOnly);
  assert.deepEqual(applyUrl("gitlab", apiOnly, "https://gitlab2.example.test/api/v4", "https://gitlab.example.test"), {
    baseUrl: "https://gitlab2.example.test/api/v4",
  });

  // A clone host that was the API host moves with it.
  const same = { baseUrl: "https://gitlab.com/api/v4", cloneBaseUrl: "https://gitlab.com" };
  assert.deepEqual(applyUrl("gitlab", same, "https://gitlab.example.test", "https://gitlab.com"), {
    baseUrl: "https://gitlab.example.test/api/v4",
    cloneBaseUrl: "https://gitlab.example.test",
  });
});

test("the webhook URL field writes url only when edited", () => {
  const config = { url: "https://hooks.example.test/orbit", secretHeader: "x" };
  const start = urlFromConfig("webhook", config);
  assert.equal(start, "https://hooks.example.test/orbit");
  assert.deepEqual(applyUrl("webhook", config, start, start), config);
  assert.deepEqual(applyUrl("webhook", config, " https://hooks.example.test/new/ ", start), {
    url: "https://hooks.example.test/new",
    secretHeader: "x",
  });
});

test("server paths open the connection section that shows the field", () => {
  for (const [path, section] of [
    ["name", "account"],
    ["credential", "account"],
    ["baseUrl", "account"],
    ["url", "account"],
    ["apiServer", "account"],
    ["namespaces", "account"],
    ["defaultNamespace", "account"],
    ["cloneBaseUrl", "advanced"],
    ["allowedResources", "advanced"],
    ["config", "advanced"],
    ["scopes", "capabilities"],
    ["connectorSlug", "service"],
  ] as const) {
    assert.equal(connectionSectionOfPath(path), section, path);
  }
});
