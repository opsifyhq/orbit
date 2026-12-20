import assert from "node:assert/strict";
import { test } from "node:test";

import { fetchEventPages } from "./execution-event-pages.ts";

/** A fake events endpoint over `total` events: oldest first, after `afterSeq`, at most `limit`. */
function fakeEndpoint(total: number) {
  const calls: Array<{ afterSeq: number; limit: number }> = [];
  const fetchPage = async (afterSeq: number, limit: number) => {
    calls.push({ afterSeq, limit });
    const items = [];
    for (let seq = afterSeq + 1; seq <= total && items.length < limit; seq += 1) items.push({ seq });
    return { items };
  };
  return { calls, fetchPage };
}

test("a long finished run is read page by page to its last event", async () => {
  const endpoint = fakeEndpoint(1_203);
  const result = await fetchEventPages(endpoint.fetchPage, { limit: 500 });
  assert.equal(result.items.length, 1_203);
  assert.equal(result.items.at(-1)?.seq, 1_203);
  assert.equal(result.complete, true);
  assert.deepEqual(
    endpoint.calls.map((call) => call.afterSeq),
    [0, 500, 1_000],
  );
});

test("a full last page costs one more request that comes back empty", async () => {
  const endpoint = fakeEndpoint(1_000);
  const result = await fetchEventPages(endpoint.fetchPage, { limit: 500 });
  assert.equal(result.items.length, 1_000);
  assert.equal(result.complete, true);
  assert.equal(endpoint.calls.length, 3);
});

test("a short run takes one request", async () => {
  const endpoint = fakeEndpoint(12);
  const result = await fetchEventPages(endpoint.fetchPage);
  assert.equal(result.items.length, 12);
  assert.equal(result.complete, true);
  assert.equal(endpoint.calls.length, 1);
  // The API refuses a limit above its shared maximum of 500.
  assert.equal(endpoint.calls[0].limit, 500);
});

test("reading stops at the page cap and says the history is incomplete", async () => {
  const endpoint = fakeEndpoint(10_000);
  const result = await fetchEventPages(endpoint.fetchPage, { limit: 100, maxPages: 3 });
  assert.equal(result.items.length, 300);
  assert.equal(result.complete, false);
  assert.equal(endpoint.calls.length, 3);
});

test("a cursor that does not advance ends the loop instead of asking forever", async () => {
  let calls = 0;
  const result = await fetchEventPages(
    async () => {
      calls += 1;
      return { items: [{ seq: 0 }, { seq: 0 }] };
    },
    { limit: 2 },
  );
  assert.equal(calls, 1);
  assert.equal(result.complete, false);
});
