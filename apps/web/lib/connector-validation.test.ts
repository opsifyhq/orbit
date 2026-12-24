import assert from "node:assert/strict";
import { test } from "node:test";

import { connectorIssues, formatValidationPath } from "./connector-validation.ts";

test("an enabled connector with no connection is invalid on its own row", () => {
  assert.deepEqual(
    connectorIssues([
      { connector: "github", connectionId: null, capabilities: ["issues.list"] },
      { connector: "telegram", capabilities: [] },
    ]),
    [
      {
        path: "spec.connectors[0].connectionId",
        message: "Choose a connection for this connector",
      },
      {
        path: "spec.connectors[1].connectionId",
        message: "Choose a connection for this connector",
      },
    ],
  );
});

test("a blank connection id is invalid too", () => {
  assert.deepEqual(
    connectorIssues([{ connector: "github", connectionId: "   " }]).map((issue) => issue.path),
    ["spec.connectors[0].connectionId"],
  );
});

test("disabled and empty connector lists stay valid", () => {
  assert.deepEqual(connectorIssues([]), []);
  assert.deepEqual(connectorIssues([{ connector: "github", connectionId: "conn-1" }]), []);
});

test("binding one connector twice needs a unique valid alias", () => {
  const paths = (bindings: Parameters<typeof connectorIssues>[0]) =>
    connectorIssues(bindings).map((issue) => `${issue.path}: ${issue.message}`);

  assert.equal(
    paths([
      { connector: "kubernetes", connectionId: "c1" },
      { connector: "kubernetes", connectionId: "c2" },
    ]).length,
    2,
  );
  assert.deepEqual(
    connectorIssues([
      { connector: "kubernetes", connectionId: "c1", alias: "prod" },
      { connector: "kubernetes", connectionId: "c2", alias: "staging" },
    ]),
    [],
  );
  assert.ok(paths([{ connector: "kubernetes", connectionId: "c1", alias: "Prod" }])[0].includes("lowercase"));
  assert.ok(
    paths([
      { connector: "kubernetes", connectionId: "c1", alias: "prod" },
      { connector: "kubernetes", connectionId: "c2", alias: "prod" },
    ])[0].includes("already used"),
  );
  assert.ok(
    paths([
      { connector: "kubernetes", connectionId: "c1", alias: "prod" },
      { connector: "kubernetes", connectionId: "c1", alias: "staging" },
    ]).some((issue) => issue.includes("already bound")),
  );
});

test("validation paths match the API envelope", () => {
  assert.equal(
    formatValidationPath(["spec", "connectors", 1, "connectionId"]),
    "spec.connectors[1].connectionId",
  );
  assert.equal(formatValidationPath(["metadata", "name"]), "metadata.name");
});
