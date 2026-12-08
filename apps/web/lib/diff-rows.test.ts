import assert from "node:assert/strict";
import { test } from "node:test";

import { sideBySide, visibleIndexes } from "./diff-rows.ts";

test("changed lines pair up and extra lines get an empty opposite cell", () => {
  const rows = sideBySide([
    { op: "equal", text: "a", oldLine: 1, newLine: 1 },
    { op: "delete", text: "b", oldLine: 2 },
    { op: "insert", text: "B", newLine: 2 },
    { op: "insert", text: "C", newLine: 3 },
    { op: "equal", text: "d", oldLine: 3, newLine: 4 },
  ]);
  assert.equal(rows.length, 4);
  assert.deepEqual(rows[1], {
    left: { line: 2, text: "b", op: "delete" },
    right: { line: 2, text: "B", op: "insert" },
  });
  assert.equal(rows[2].left, null);
  assert.equal(rows[2].right?.text, "C");
  assert.equal(rows[3].left?.line, 3);
  assert.equal(rows[3].right?.line, 4);
});

test("long unchanged runs collapse around changes", () => {
  const ops = ["equal", "equal", "equal", "equal", "equal", "insert", "equal", "equal", "equal", "equal", "equal"];
  assert.deepEqual(visibleIndexes(ops, 1), [null, 4, 5, 6, null]);
  assert.deepEqual(visibleIndexes(["equal", "equal"], 1), []);
  assert.deepEqual(visibleIndexes(["delete"], 3), [0]);
});
