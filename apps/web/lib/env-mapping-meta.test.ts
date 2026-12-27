import assert from "node:assert/strict";
import { test } from "node:test";

import {
  brokenVariables,
  draftIssues,
  emptyRow,
  envState,
  nameError,
  suggestName,
  toEntries,
  toRows,
  variableSummary,
} from "./env-mapping-meta.ts";

const mapping = {
  mappings: [
    { envVar: "GITLAB_TOKEN", connectionId: "c1" },
    { envVar: "SLACK_URL", secretKey: "slack", secretRef: "secret://env/1" },
    { envVar: "OLD_TOKEN", connectionId: "gone" },
    { envVar: "BARE", connectionId: "c2" },
  ],
};

test("rows round-trip to entries with one source each, keeping the secret ref", () => {
  const rows = toRows(mapping);
  assert.equal(rows[1].source, "secret");
  rows[0] = { ...rows[0], secretKey: "stale" };
  rows.push(emptyRow());
  const entries = toEntries(rows);
  assert.equal(entries.length, 4, "empty rows are dropped");
  assert.deepEqual(entries[0], { envVar: "GITLAB_TOKEN", connectionId: "c1", secretKey: null });
  assert.equal(entries[1].secretRef, "secret://env/1");
});

test("names are checked for shape and duplicates", () => {
  const names = ["A", "A", "1BAD"];
  assert.equal(nameError({ ...emptyRow(), envVar: "A" }, names), "This name is used twice");
  assert.match(nameError({ ...emptyRow(), envVar: "1BAD" }, names) ?? "", /not starting with a digit/);
  assert.equal(suggestName("gitlab-ce"), "GITLAB_CE_TOKEN");
});

test("draftIssues lists what blocks a save by section", () => {
  const issues = draftIssues("", [{ ...emptyRow(), envVar: "TOKEN" }]);
  assert.deepEqual(
    issues.map((issue) => issue.section),
    ["details", "variables"],
  );
  assert.equal(issues[1].message, "Choose where TOKEN comes from.");
  assert.deepEqual(draftIssues("x", [emptyRow()]).map((issue) => issue.message), ["Add at least one variable."]);
  assert.deepEqual(draftIssues("x", toRows(mapping)), []);
});

test("only a variable whose connection has no credential needs attention", () => {
  const connections = new Map([
    ["c1", { id: "c1", name: "GitLab", connectorSlug: "gitlab", hasCredential: true }],
    ["c2", { id: "c2", name: "Bare", connectorSlug: "webhook", hasCredential: false }],
  ]);
  // OLD_TOKEN comes from a connection that is not in the list: the viewer may not see it,
  // and the variable works.
  assert.deepEqual(brokenVariables(mapping, connections), ["BARE"]);
  assert.deepEqual(brokenVariables(mapping, null), [], "unknown until connections load");
  assert.equal(envState(1, 0), "attention");
  assert.equal(envState(0, 1), "in_use");
  assert.equal(envState(0, 0), "unused");
  assert.equal(variableSummary(mapping), "GITLAB_TOKEN, SLACK_URL and 2 more");
  assert.equal(variableSummary({ mappings: mapping.mappings.slice(0, 3) }), "GITLAB_TOKEN, SLACK_URL, OLD_TOKEN");
});

test("literal values are write-only and can be kept while editing", () => {
  const rows = toRows({ mappings: [{ envVar: "MODE", hasValue: true }] });
  assert.equal(rows[0].source, "value");
  assert.equal(rows[0].hasValue, true);
  assert.deepEqual(toEntries(rows), [{ envVar: "MODE", connectionId: null, secretKey: null, hasValue: true }]);
  rows[0] = { ...rows[0], value: "production" };
  assert.deepEqual(toEntries(rows), [
    { envVar: "MODE", connectionId: null, secretKey: null, value: "production", hasValue: true },
  ]);
  assert.deepEqual(draftIssues("x", [{ ...emptyRow(), envVar: "MODE", source: "value" }]).map((issue) => issue.message), [
    "Choose where MODE comes from.",
  ]);
});

test("a row with a source but no name stops the save instead of being dropped", () => {
  const unnamed = "Name every variable, or remove the rows without a name.";
  const messages = (row: Partial<ReturnType<typeof emptyRow>>) =>
    draftIssues("x", [...toRows(mapping), { ...emptyRow(), ...row }]).map((issue) => issue.message);
  assert.deepEqual(messages({ connectionId: "c1" }), [unnamed]);
  assert.deepEqual(messages({ source: "secret", secretKey: "slack" }), [unnamed]);
  assert.deepEqual(messages({ source: "value", value: "x" }), [unnamed]);
  assert.deepEqual(messages({ source: "value", hasValue: true }), [unnamed]);
  assert.deepEqual(messages({}), [], "a row that is empty is still left out");
});

test("a copied or renamed variable asks for its stored value again", () => {
  const stored = { mappings: [{ envVar: "MODE", hasValue: true }] };
  assert.deepEqual(draftIssues("x", toRows(stored)), []);
  const again = "Enter the value of MODE again. A stored value is not copied to another set or name.";
  assert.deepEqual(draftIssues("x", toRows(stored, true)).map((issue) => issue.message), [again]);

  const renamed = toRows(stored).map((row) => ({ ...row, envVar: "LEVEL" }));
  assert.match(draftIssues("x", renamed)[0].message, /value of LEVEL again/);
  assert.deepEqual(toEntries(renamed.map((row) => ({ ...row, value: "high" }))), [
    { envVar: "LEVEL", connectionId: null, secretKey: null, value: "high" },
  ]);
});
