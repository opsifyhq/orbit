import assert from "node:assert/strict";
import { test } from "node:test";
import { autonomyInShort, mayChange } from "./presentation.ts";

test("an agent may change something only from level 3, in the connection page's words", () => {
  const effects = ["write", "external_side_effect"];
  assert.deepEqual(mayChange(effects, 3), ["Can change data", "Can publish or send"]);
  assert.deepEqual(mayChange(["write"], 4), ["Can change data"]);
  assert.deepEqual(mayChange(effects, 2), []);
  assert.deepEqual(mayChange(effects, null), []);
  assert.deepEqual(mayChange([], 4), []);
});

test("the autonomy level in short says what the level allows", () => {
  assert.deepEqual([1, 2, 3, 4].map(autonomyInShort), [
    "reads only",
    "proposes, changes nothing",
    "changes need approval",
    "may act within its limits",
  ]);
  assert.equal(autonomyInShort(null), "autonomy");
});
