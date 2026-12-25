import assert from "node:assert/strict";
import { afterEach, test } from "node:test";

import { setOutputEnabled } from "./outputs.ts";

const realFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = realFetch;
});

test("turning a notification off or on changes nothing else, so it keeps its agents", async () => {
  const sent: Array<[string | undefined, unknown]> = [];
  globalThis.fetch = async (_url, init) => {
    sent.push([init?.method, JSON.parse(String(init?.body))]);
    return Response.json({ id: "o1" });
  };
  await setOutputEnabled("o1", false);
  await setOutputEnabled("o1", true);
  assert.deepEqual(sent, [
    ["PATCH", { enabled: false }],
    ["PATCH", { enabled: true }],
  ]);
});
