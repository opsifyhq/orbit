import assert from "node:assert/strict";
import { test } from "node:test";

import { enqueueSummary } from "./team-queue.ts";

const created = { created: true };
const existing = { created: false };

test("new items are counted as added", () => {
  assert.equal(enqueueSummary([created]), "Item added");
  assert.equal(enqueueSummary([created, created, created]), "3 items added");
});

test("items that were already queued are not counted as added", () => {
  assert.equal(enqueueSummary([created, existing]), "1 item added; 1 was already queued");
  assert.equal(enqueueSummary([created, created, existing, existing]), "2 items added; 2 were already queued");
  assert.equal(enqueueSummary([existing]), "Nothing added: the item was already queued");
  assert.equal(enqueueSummary([existing, existing]), "Nothing added: all 2 items were already queued");
});
