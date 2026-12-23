import assert from "node:assert/strict";
import test from "node:test";

import { JUST_SHOWN_MS, createShownErrors } from "./shown-errors.ts";

test("a page change takes the errors of the page that was left, once", () => {
  let now = 0;
  const shown = createShownErrors(() => now);
  shown.add("old");
  now = JUST_SHOWN_MS + 1;
  shown.add("raised by the step that changed the page");
  assert.deepEqual(shown.takeOlder(), ["old"]);
  assert.deepEqual(shown.takeOlder(), []);
  assert.equal(shown.has("old"), false);
  assert.equal(shown.has("raised by the step that changed the page"), true);
  now += JUST_SHOWN_MS + 1;
  assert.deepEqual(shown.takeOlder(), ["raised by the step that changed the page"]);
});

test("the same error shown again counts from the last time, and a success takes them all", () => {
  let now = 0;
  const shown = createShownErrors(() => now);
  shown.add("a");
  now = JUST_SHOWN_MS;
  shown.add("a");
  now += 10;
  assert.deepEqual(shown.takeOlder(), []);
  assert.deepEqual(shown.takeAll(), ["a"]);
});
