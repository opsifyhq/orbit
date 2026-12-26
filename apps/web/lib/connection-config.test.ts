import assert from "node:assert/strict";
import { test } from "node:test";

import {
  applyUrl,
  connectionSectionOfPath,
  describeLimit,
  emptyUrlError,
  formatList,
  parseList,
  setConfigField,
  urlFromConfig,
  withoutBlankKubernetesFields,
} from "./connection-config.ts";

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

test("a list field takes entries separated by commas, or a pasted JSON list", () => {
  assert.deepEqual(parseList("example/docs"), ["example/docs"]);
  assert.deepEqual(parseList(" example/docs , example/app, "), ["example/docs", "example/app"]);
  assert.deepEqual(parseList('["example/docs", " example/app "]'), ["example/docs", "example/app"]);
  assert.deepEqual(parseList("*@customer.test"), ["*@customer.test"]);
  assert.deepEqual(parseList(""), []);
  assert.deepEqual(parseList("[]"), []);
});

test("text that names no entry is an error, never an empty list", () => {
  // An empty list means "no limit" for repositories, so nothing unreadable may become one.
  for (const text of ["[", '["example/docs"', "[1]", '[""]', ","]) assert.equal(parseList(text), null, text);
});

test("a limit typed as text replaces the stored one", () => {
  const wide = JSON.stringify({ allowedRepositories: ["example/docs", "example/restricted"] });
  const narrowed = setConfigField(wide, "allowedRepositories", "example/docs", { type: "array" });
  assert.deepEqual(JSON.parse(narrowed.configText), { allowedRepositories: ["example/docs"] });
  const unreadable = setConfigField(wide, "allowedRepositories", '["example/docs"', { type: "array" });
  assert.equal(unreadable.configText, wide);
  assert.match(unreadable.error ?? "", /complete list/);
});

test("a stored list is shown the way it is typed", () => {
  for (const list of [["example/docs", "example/app"], ["*"], []]) assert.deepEqual(parseList(formatList(list)), list);
  assert.deepEqual(parseList(formatList(["a,b", "c"])), ["a,b", "c"]);
  assert.equal(formatList(undefined), "");
  assert.equal(formatList("example/docs"), "example/docs");
});

test("a connection says when no repository limit applies", () => {
  assert.deepEqual(describeLimit("github", { baseUrl: "x", allowedRepositories: ["example/docs"] }), {
    baseUrl: "x",
    allowedRepositories: "example/docs",
  });
  assert.equal(describeLimit("gitlab", { allowedProjects: ["group/a", "group/b"] }).allowedProjects, "group/a, group/b");
  // The broker ignores a value that is not a list, so it is not shown as a limit.
  for (const config of [{}, { allowedRepositories: [] }, { allowedRepositories: [" "] }, { allowedRepositories: "example/docs" }]) {
    assert.match(String(describeLimit("github", config).allowedRepositories), /^Any repository$/);
  }
  assert.match(String(describeLimit("gitlab", {}).allowedProjects), /^Any project$/);
  assert.deepEqual(describeLimit("s3", {}), {});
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

test("an address that was set cannot be saved empty", () => {
  assert.match(emptyUrlError("gitlab", " ", "https://gitlab.example.test") ?? "", /Enter the URL/);
  assert.equal(emptyUrlError("gitlab", "", ""), null);
  assert.equal(emptyUrlError("gitlab", "https://gitlab.example.test", ""), null);
  assert.equal(emptyUrlError("webhook", "", ""), "Enter the webhook URL.");
});

test("a cleared Kubernetes field is left out, not stored as empty text", () => {
  assert.deepEqual(
    withoutBlankKubernetesFields({ authMode: "kubeconfig", context: "", caCert: " ", defaultNamespace: "", apiServer: "" }),
    { authMode: "kubeconfig", apiServer: "" },
  );
  assert.deepEqual(withoutBlankKubernetesFields({ context: "prod" }), { context: "prod" });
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
    ["allowedRepositories", "account"],
    ["allowedProjects", "advanced"],
    ["allowedGroups", "advanced"],
    ["cloneBaseUrl", "advanced"],
    ["allowedResources", "advanced"],
    ["config", "advanced"],
    ["scopes", "capabilities"],
    ["connectorSlug", "service"],
  ] as const) {
    assert.equal(connectionSectionOfPath(path), section, path);
  }
});
