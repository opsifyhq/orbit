import assert from "node:assert/strict";
import { test } from "node:test";

import { claimReleaseLine } from "./claim-release.ts";

test("a released or never claimed item says nothing", () => {
  assert.equal(claimReleaseLine({ status: "cancelled", releaseState: "released" }), null);
  assert.equal(claimReleaseLine({ status: "cancelled" }), null);
  // A requeued item has no release any more, whatever an old answer carried.
  assert.equal(claimReleaseLine({ status: "pending", releaseState: "kept" }), null);
});

test("a pending release names the label and the last attempt", () => {
  assert.deepEqual(claimReleaseLine({ status: "cancelled", releaseState: "pending" }, "agent-in-progress"), {
    text: "The label agent-in-progress is still on the issue. ORBIT tries again the next time the team's work source is polled.",
    attention: false,
  });
  assert.equal(
    claimReleaseLine({ status: "cancelled", releaseState: "pending", releaseError: "connector returned 502." })?.text,
    "The claim label is still on the issue. ORBIT tries again the next time the team's work source is polled (last attempt: connector returned 502).",
  );
});

test("a kept label says why and what to do", () => {
  assert.deepEqual(
    claimReleaseLine(
      { status: "cancelled", releaseState: "kept", releaseError: "the claim was never confirmed" },
      "agent-in-progress",
    ),
    {
      text: "The label agent-in-progress stays on the issue: the claim was never confirmed. Remove it there when nobody else is working on the issue.",
      attention: true,
    },
  );
});
