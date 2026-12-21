import assert from "node:assert/strict";
import { test } from "node:test";
import { demoContents, removalSentence } from "./demo-data.ts";

const agent = (name: string) => ({ id: name, name });

test("the confirmation names what will be removed", () => {
  assert.equal(
    demoContents({ agents: [agent("a"), agent("b")], connections: [agent("c")] }),
    "2 demo agents, their runs and approvals, and 1 demo connection",
  );
  assert.equal(demoContents({ agents: [], connections: [agent("c")] }), "1 demo connection");
  assert.equal(demoContents({ agents: [], connections: [] }), "");
});

test("a removal says what went and what had to stay", () => {
  assert.equal(
    removalSentence({
      removedAgents: [agent("a")],
      removedConnections: [agent("c")],
      keptConnections: [],
    }),
    "Removed 1 demo agent, their runs and approvals, and 1 demo connection.",
  );
  assert.equal(
    removalSentence({
      removedAgents: [agent("a"), agent("b")],
      removedConnections: [],
      keptConnections: [agent("Demo notes")],
    }),
    "Removed 2 demo agents, their runs and approvals. Kept Demo notes: an agent of yours uses it. Remove it under Connections when nothing uses it.",
  );
  assert.equal(
    removalSentence({ removedAgents: [], removedConnections: [], keptConnections: [] }),
    "There was no demo data to remove.",
  );
});
