import assert from "node:assert/strict";
import { test } from "node:test";

import {
  DEFAULT_PARAMS,
  connectionHealth,
  credentialOptional,
  effectGroup,
  hasAnyFilter,
  listConnections,
  readParams,
  secondaryFilterCount,
  tallyEffects,
  tallySummary,
  writeParams,
  type ListedConnection,
} from "./connection-list.ts";

const connection = (name: string, extra: Partial<ListedConnection> = {}): ListedConnection => ({
  id: name,
  name,
  connectorName: "GitHub",
  connectorSlug: "github",
  scopes: [],
  status: "active",
  hasCredential: true,
  lastCheckedAt: "2026-12-01T00:00:00Z",
  visibility: "org",
  ...extra,
});

test("expired and revoked are blocked; a failed check is not", () => {
  assert.equal(connectionHealth({ status: "expired", lastCheckedAt: "x" }), "blocked");
  assert.equal(connectionHealth({ status: "revoked" }), "blocked");
  assert.equal(connectionHealth({ status: "error", lastCheckedAt: "x" }), "error");
  assert.equal(connectionHealth({ status: "active" }), "unchecked");
  assert.equal(connectionHealth({ status: "active", lastCheckedAt: "x" }), "connected");
});

test("params round-trip through the URL and drop defaults", () => {
  const params = { ...DEFAULT_PARAMS, q: "prod", status: "blocked" as const, sort: "name" as const };
  const query = writeParams(params);
  assert.equal(query, "q=prod&status=blocked&sort=name");
  assert.deepEqual(readParams(new URLSearchParams(query)), params);
  assert.equal(writeParams(DEFAULT_PARAMS), "");
  assert.deepEqual(readParams(new URLSearchParams("status=bogus&sort=bogus&access=bogus")), DEFAULT_PARAMS);
});

test("filter counts", () => {
  assert.equal(secondaryFilterCount({ ...DEFAULT_PARAMS, team: "none", access: "private" }), 2);
  assert.equal(hasAnyFilter(DEFAULT_PARAMS), false);
  assert.equal(hasAnyFilter({ ...DEFAULT_PARAMS, q: " " }), false);
  assert.equal(hasAnyFilter({ ...DEFAULT_PARAMS, status: "error" }), true);
});

test("problems sort first, then by name", () => {
  const rows = [
    connection("Zed"),
    connection("Alpha", { status: "active", lastCheckedAt: null }),
    connection("Broken", { status: "error" }),
    connection("Gone", { status: "revoked" }),
    connection("Bare", { hasCredential: false }),
  ];
  const { visible, counts } = listConnections(rows, DEFAULT_PARAMS);
  assert.deepEqual(
    visible.map((row) => row.name),
    ["Gone", "Broken", "Bare", "Alpha", "Zed"],
  );
  assert.deepEqual(counts, { all: 5, blocked: 1, error: 1, unchecked: 1, connected: 2 });
});

test("a service that needs no credential does not need attention for having none", () => {
  assert.equal(credentialOptional(["hmac_webhook", "none"]), true);
  assert.equal(credentialOptional(["api_token"]), false);
  assert.equal(credentialOptional(undefined), false);
  const rows = [
    connection("Hook", { connectorSlug: "webhook", hasCredential: false }),
    connection("Bare", { hasCredential: false }),
  ];
  const { visible } = listConnections(rows, DEFAULT_PARAMS, undefined, (slug) => slug === "webhook");
  assert.deepEqual(visible.map((row) => row.name), ["Bare", "Hook"]);
});

test("status filters rows but counts stay within search", () => {
  const rows = [connection("Prod GitHub"), connection("Prod broken", { status: "error" }), connection("Dev")];
  const { visible, counts } = listConnections(rows, { ...DEFAULT_PARAMS, q: "prod", status: "error" });
  assert.deepEqual(visible.map((row) => row.name), ["Prod broken"]);
  assert.equal(counts.all, 2);
  assert.equal(counts.connected, 1);
});

test("search matches capability labels, team and access filter", () => {
  const rows = [
    connection("A", { scopes: ["issues.read"], ownerTeamId: "t1" }),
    connection("B", { visibility: "private" }),
  ];
  const label = (scope: string) => (scope === "issues.read" ? "Read issues" : scope);
  assert.deepEqual(listConnections(rows, { ...DEFAULT_PARAMS, q: "read issues" }, label).visible.map((r) => r.id), ["A"]);
  assert.deepEqual(listConnections(rows, { ...DEFAULT_PARAMS, team: "none" }).visible.map((r) => r.id), ["B"]);
  assert.deepEqual(listConnections(rows, { ...DEFAULT_PARAMS, team: "t1" }).visible.map((r) => r.id), ["A"]);
  assert.deepEqual(listConnections(rows, { ...DEFAULT_PARAMS, access: "private" }).visible.map((r) => r.id), ["B"]);
});

test("an undescribed capability is unknown, never read only", () => {
  assert.equal(effectGroup(undefined), "unknown");
  assert.equal(effectGroup("teleport"), "unknown");
  assert.equal(effectGroup("none"), "read");
  const tally = tallyEffects(["read", "external_side_effect", undefined, "write", "read"]);
  assert.deepEqual(tally, { external: 1, write: 1, read: 2, unknown: 1 });
  assert.equal(tallySummary(tally), "1 publish or send · 1 change data · 2 read only · 1 unknown effect");
  assert.equal(tallySummary(tallyEffects([])), "");
});
