import assert from "node:assert/strict";
import { test } from "node:test";

import { WHO_LIMIT, shownWho } from "./who-options.ts";

const options = Array.from({ length: 10 }, (_, index) => ({ id: `${index}`, name: `Agent ${index}`, detail: index === 9 ? "Mock" : "Pi" }));

test("a long list is folded and the chosen one stays in view", () => {
  const plain = shownWho(options, { search: "", chosen: "", all: false });
  assert.equal(plain.shown.length, WHO_LIMIT);
  assert.equal(plain.folded, 4);
  const chosen = shownWho(options, { search: "", chosen: "9", all: false });
  assert.equal(chosen.shown[0].id, "9");
  assert.equal(chosen.shown.length + chosen.folded, 10);
  assert.equal(shownWho(options, { search: "", chosen: "", all: true }).folded, 0);
});

test("what this person may not run comes after what they may", () => {
  const mixed = [{ ...options[0], locked: true }, options[1], { ...options[2], locked: true }, options[3]];
  assert.deepEqual(shownWho(mixed, { search: "", chosen: "", all: false }).shown.map((item) => item.id), ["1", "3", "0", "2"]);
});

test("search matches name and detail and keeps the chosen one", () => {
  assert.deepEqual(shownWho(options, { search: "mock", chosen: "", all: false }).shown.map((item) => item.id), ["9"]);
  const kept = shownWho(options, { search: "mock", chosen: "2", all: false });
  assert.deepEqual(kept.shown.map((item) => item.id), ["2", "9"]);
  assert.equal(kept.matches, 1);
  assert.equal(shownWho(options, { search: "nothing", chosen: "", all: false }).matches, 0);
  const described = [...options, { id: "10", name: "Agent 10", about: "Sorts the inbox", detail: "Pi" }];
  assert.equal(shownWho(described, { search: "INBOX", chosen: "", all: false }).shown[0].id, "10");
});
