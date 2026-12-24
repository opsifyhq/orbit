import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

import {
  AUDIT_AREAS,
  auditActionLabel,
  auditCapability,
  auditMetadataText,
  auditNextCursor,
  auditTargetLabel,
  auditTargetTypeLabel,
} from "./audit.ts";

test("the next cursor is the numeric id, and absent on the last page", () => {
  assert.equal(auditNextCursor({ nextCursor: "4711" }), 4711);
  assert.equal(auditNextCursor({ nextCursor: null }), undefined);
  assert.equal(auditNextCursor({}), undefined);
  assert.equal(auditNextCursor({ nextCursor: "not-a-number" }), undefined);
});

test("a row names its target, falling back to the short id", () => {
  const id = "0b7c6f9e-1d2a-4c55-9a77-1f00aa11bb22";
  assert.equal(auditTargetLabel({ targetId: id, metadata: { name: "Nightly triage" } }), "Nightly triage");
  assert.equal(auditTargetLabel({ targetId: id, metadata: { slug: "triage" } }), "triage");
  assert.equal(auditTargetLabel({ targetId: id, metadata: { name: "  " } }), "0b7c6f9e");
  assert.equal(auditTargetLabel({ targetId: id, metadata: {} }), "0b7c6f9e");
  assert.equal(auditTargetLabel({ targetId: null, metadata: [] }), undefined);
  assert.equal(
    auditTargetLabel({ targetId: id, targetType: "connection", metadata: {} }),
    "connection 0b7c6f9e",
  );
  assert.equal(auditTargetLabel({ targetId: id, targetType: "team", metadata: {} }), "access team 0b7c6f9e");
});

test("a row names what the server looked up", () => {
  const id = "0b7c6f9e-1d2a-4c55-9a77-1f00aa11bb22";
  assert.equal(auditTargetLabel({ targetId: id, targetType: "connection", targetName: "Team GitHub", metadata: {} }), "Team GitHub");
  assert.equal(auditCapability({ metadata: { capability: "issues.create" } }), "issues.create");
  assert.equal(auditCapability({ metadata: {} }), undefined);
});

test("a rejected action is not called failed", () => {
  const label = (error: string) => auditActionLabel("tool.call.failed", (value) => value, "connection", { error });
  assert.equal(label("capability 'x' requires approval; request rejected"), "Action rejected by a person");
  assert.match(label("capability 'x' requires approval; request expired"), /nobody answered/);
  assert.equal(label("connection refused"), "Action failed");
});

test("approvals read as granted, other actions are humanized", () => {
  const humanize = (value: string) => value.replace(".", " ");
  assert.equal(auditActionLabel("approval.approved", humanize), "Approval granted");
  assert.equal(auditActionLabel("agent.created", humanize), "agent created");
});

test("access teams and agent teams read differently, including older team rows", () => {
  const humanize = (value: string) => value;
  assert.equal(auditActionLabel("access_team.created", humanize), "Access team created");
  assert.equal(auditActionLabel("access_team.member_changed", humanize), "Access team membership changed");
  assert.equal(auditActionLabel("team.created", humanize), "Agent team created");
  assert.equal(auditActionLabel("team.created", humanize, "agent_team"), "Agent team created");
  // Before the access_team family existed, access-team rows were team.* on a `team` target.
  assert.equal(auditActionLabel("team.created", humanize, "team"), "Access team created");
  assert.equal(auditActionLabel("team.member_changed", humanize, "team"), "Access team membership changed");
  assert.equal(auditTargetTypeLabel("team"), "access team");
  assert.equal(auditTargetTypeLabel("agent_team"), "agent team");
  assert.equal(auditTargetTypeLabel("worker_profile"), "worker setup");
});

test("people events have their own labels", () => {
  const humanize = (value: string) => value;
  assert.equal(auditActionLabel("user.created", humanize), "Person added");
  assert.equal(auditActionLabel("user.deactivated", humanize), "Person deactivated");
  assert.equal(auditActionLabel("user.reactivated", humanize), "Person reactivated");
  assert.equal(auditActionLabel("user.role_changed", humanize), "Role changed");
  assert.equal(auditActionLabel("settings.harness.update", humanize), "Default harness changed");
});

test("tests of a stored credential read as the pages name them", () => {
  const humanize = (value: string) => value;
  assert.equal(auditActionLabel("provider.tested", humanize), "Model provider tested");
  assert.equal(auditActionLabel("connection.tested", humanize), "Connection checked");
});

test("there are separate filters for access teams and agent teams", () => {
  const labels = new Map(AUDIT_AREAS.map((area) => [area.value, area.label]));
  assert.equal(labels.get("access_team"), "Access teams");
  assert.equal(labels.get("team"), "Agent teams");
});

test("empty metadata shows nothing; other metadata is pretty JSON", () => {
  assert.equal(auditMetadataText({}), undefined);
  assert.equal(auditMetadataText(null), undefined);
  assert.equal(auditMetadataText({ fields: ["name"] }), '{\n  "fields": [\n    "name"\n  ]\n}');
});

test("every kind of action the platform records can be filtered on", () => {
  // The calls that record an action, up to the end of the statement. Capability ids
  // ("mail.search") look like actions, so only these calls count.
  const call = /\b(?:audit::record|append_audit_log|insert_audit_log|audit_item|audit_system|audit_denied_run)\(([^;]*);/g;
  const families = new Set<string>();
  for (const source of ["orbit-api", "orbit-store"]) {
    const folder = new URL(`../../../crates/${source}/src/`, import.meta.url);
    for (const file of readdirSync(folder, { recursive: true, encoding: "utf8" })) {
      if (!file.endsWith(".rs")) continue;
      for (const [, args] of readFileSync(new URL(file, folder), "utf8").matchAll(call)) {
        const family = /"([a-z0-9_]+)\.[a-z0-9_.]+"/.exec(args)?.[1];
        if (family) families.add(family);
      }
    }
  }
  assert.ok(families.size > 20, `found only ${families.size}`);
  const areas = new Set(AUDIT_AREAS.map((area) => area.value));
  assert.deepEqual([...families].filter((family) => !areas.has(family)).sort(), []);
});

test("area values are action families the API accepts", () => {
  for (const area of AUDIT_AREAS) assert.match(area.value, /^[a-z0-9_]+$/);
  assert.equal(new Set(AUDIT_AREAS.map((area) => area.value)).size, AUDIT_AREAS.length);
});
