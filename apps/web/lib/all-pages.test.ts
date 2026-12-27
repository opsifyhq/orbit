import assert from "node:assert/strict";
import { test } from "node:test";

import { fetchAllPages, listPagePath } from "./all-pages.ts";

/** A list of `size` numbers that returns two per request; the cursor is the next index. */
const endpoint = (size: number) => async (cursor?: string) => {
  const start = Number(cursor ?? 0);
  const items = Array.from({ length: Math.min(2, size - start) }, (_, index) => start + index);
  return { items, total: size, nextCursor: start + 2 < size ? String(start + 2) : null };
};

test("every page of a list is read", async () => {
  assert.deepEqual(await fetchAllPages(endpoint(5)), { items: [0, 1, 2, 3, 4], total: 5, nextCursor: null });
  assert.deepEqual(await fetchAllPages(endpoint(0)), { items: [], total: 0, nextCursor: null });
});

test("reading stops at the page limit and says that there is more", async () => {
  assert.deepEqual(await fetchAllPages(endpoint(5), 2), { items: [0, 1, 2, 3], total: 5, nextCursor: "4" });
});

test("a cursor is escaped in the address", () => {
  assert.equal(listPagePath("/api/v1/skills"), "/api/v1/skills?limit=500");
  assert.equal(listPagePath("/api/v1/skills", "a+b="), "/api/v1/skills?limit=500&cursor=a%2Bb%3D");
});
