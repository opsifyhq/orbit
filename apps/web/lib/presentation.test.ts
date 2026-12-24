import assert from "node:assert/strict";
import { test } from "node:test";
import { mayChange } from "./presentation.ts";

test("an agent may change something only from level 3, in the connection page's words", () => {
  const effects = ["write", "external_side_effect"];
  assert.deepEqual(mayChange(effects, 3), ["Can change data", "Can publish or send"]);
  assert.deepEqual(mayChange(["write"], 4), ["Can change data"]);
  assert.deepEqual(mayChange(effects, 2), []);
  assert.deepEqual(mayChange(effects, null), []);
  assert.deepEqual(mayChange([], 4), []);
});
