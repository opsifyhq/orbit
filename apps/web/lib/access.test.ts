import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import {
  ALL_PERMISSIONS,
  BUILTIN_ROLE_PERMISSIONS,
  canActOn,
  canGrantRole,
  NO_OWNER_TEAM,
  ORG_ROLE_HINTS,
  PERMISSION_LABELS,
  ROLE_ABILITIES,
  bulkAccessChange,
  roleAbilityTable,
  teamResourceHref,
  teamRoleLabel,
} from "./access.ts";

const RUST = readFileSync(
  new URL("../../../crates/orbit-security/src/permissions.rs", import.meta.url),
  "utf8",
);

/** `AgentsRead` → `agents:read`, read from the Rust `as_str` arms. */
function variantNames(): Map<string, string> {
  const names = new Map<string, string>();
  for (const match of RUST.matchAll(/Self::(\w+)\s*=>\s*"([a-z_]+:[a-z_]+)"/g)) names.set(match[1], match[2]);
  return names;
}

/** The permissions `Permission::allows` grants a role listed with `matches!(permission, A | B)`. */
function rustRole(role: string): string[] {
  const block = RUST.match(new RegExp(`UserRole::${role} => matches!\\(\\s*permission,([^)]*)\\)`, "s"));
  assert.ok(block, `UserRole::${role} not found in permissions.rs`);
  const names = variantNames();
  return block[1]
    .split("|")
    .map((part) => part.trim())
    .filter(Boolean)
    .map((variant) => names.get(variant) ?? variant);
}

test("built-in role permissions mirror permissions.rs", () => {
  assert.deepEqual([...BUILTIN_ROLE_PERMISSIONS.viewer].sort(), rustRole("Viewer").sort());
  assert.deepEqual([...BUILTIN_ROLE_PERMISSIONS.operator].sort(), rustRole("Operator").sort());
  assert.match(RUST, /UserRole::Admin => !matches!\(permission, SettingsWrite\)/);
  assert.deepEqual(
    [...BUILTIN_ROLE_PERMISSIONS.admin].sort(),
    ALL_PERMISSIONS.filter((permission) => permission !== "settings:write").sort(),
  );
});

test("every API permission has a label and a group", () => {
  const api = [...variantNames().values()].sort();
  assert.deepEqual(Object.keys(PERMISSION_LABELS).sort(), api);
  assert.deepEqual([...ALL_PERMISSIONS].sort(), api);
});

test("a resource of an access team links to its own page", () => {
  assert.equal(teamResourceHref("providers", "p1"), "/models/p1");
  assert.equal(teamResourceHref("worker_profiles", "w1"), "/workers?edit=w1");
  assert.equal(teamResourceHref("tool_policies", "p1"), "/settings/tool-policies");
  assert.equal(teamResourceHref("triggers", "t1", { agentTeamId: "a1" }), "/agent-teams/a1");
  // A trigger is on the page of what it starts, which can still be unknown.
  assert.equal(teamResourceHref("triggers", "t1"), null);
});

test("access-team roles never reuse an organization role name", () => {
  assert.deepEqual(["lead", "member", "viewer"].map(teamRoleLabel), ["Manager", "Contributor", "Read-only"]);
});

test("the role table answers each action for Owner, Admin, Operator and Viewer", () => {
  const mark = (yes: boolean) => (yes ? "Yes" : "No");
  const rows = roleAbilityTable().map((row) => [
    row.action,
    row.permission,
    [row.can.owner, row.can.admin, row.can.operator, row.can.viewer].map(mark).join(" "),
  ]);
  assert.deepEqual(rows, [
    ["Create and edit agents", "agents:write", "Yes Yes Yes No"],
    ["Run agents", "executions:create", "Yes Yes Yes No"],
    ["Approve actions", "approvals:decide", "Yes Yes No No"],
    ["Add people", "members:write", "Yes Yes No No"],
    ["Add connections", "connections:write", "Yes Yes Yes No"],
    ["Add model providers", "providers:write", "Yes Yes No No"],
    // Admin holds everything except settings:write, so these four are Owner only.
    ["Build agent teams", "settings:write", "Yes No No No"],
    ["Manage workers", "settings:write", "Yes No No No"],
    ["Set up notifications", "settings:write", "Yes No No No"],
    ["Change settings", "settings:write", "Yes No No No"],
    ["Read the audit log", "audit:read", "Yes Yes No No"],
  ]);
  for (const { permission } of ROLE_ABILITIES) assert.ok(ALL_PERMISSIONS.includes(permission), permission);
});

test("the handbook shows the same role table", () => {
  const handbook = readFileSync(new URL("../../../docs/guide/rbac.md", import.meta.url), "utf8");
  const mark = (yes: boolean) => (yes ? "Yes" : "No");
  for (const row of roleAbilityTable()) {
    const line = `| ${row.action} | ${[row.can.owner, row.can.admin, row.can.operator, row.can.viewer].map(mark).join(" | ")} |`;
    assert.ok(handbook.includes(line), `docs/guide/rbac.md lacks: ${line}`);
  }
});

test("Admin and Operator hints name what only an Owner can do, on one line", () => {
  for (const role of ["admin", "operator"]) {
    assert.match(ORG_ROLE_HINTS[role], /cannot .*workers, notifications, agent teams or settings/);
    assert.ok(!ORG_ROLE_HINTS[role].includes("\n"));
  }
});

test("a change of access for a selection holds only what was chosen", () => {
  assert.deepEqual(bulkAccessChange(["a"], "", "t1"), { ids: ["a"], ownerTeamId: "t1" });
  assert.deepEqual(bulkAccessChange(["a"], "", NO_OWNER_TEAM), { ids: ["a"], clearOwnerTeam: true });
  assert.deepEqual(bulkAccessChange(["a"], "private", ""), { ids: ["a"], visibility: "private" });
  assert.deepEqual(bulkAccessChange(["a"], "team", "t1"), { ids: ["a"], visibility: "team", ownerTeamId: "t1" });
});

test("there is nothing to save without a choice, or for a team that is not named", () => {
  assert.equal(bulkAccessChange(["a"], "", ""), null);
  assert.equal(bulkAccessChange([], "private", ""), null);
  assert.equal(bulkAccessChange(["a"], "team", ""), null);
  assert.equal(bulkAccessChange(["a"], "team", NO_OWNER_TEAM), null);
});

test("nobody changes a person whose role has permissions they lack", () => {
  const customRoles = [
    { name: "people", permissions: ["members:read", "members:write"] },
    { name: "auditor", permissions: ["audit:read"] },
  ];
  const helper = { myRole: "people", permissions: ["members:read", "members:write"], customRoles };
  const may = (role: string, context = helper) => [canActOn({ role }, context), canGrantRole(role, context)];
  assert.deepEqual(may("owner"), [false, false]);
  assert.deepEqual(may("admin"), [false, false]);
  assert.deepEqual(may("auditor"), [false, false]);
  assert.deepEqual(may("people"), [true, true]);
  // A deleted role gives nothing: its holder can get another role, but nobody can get this one.
  assert.deepEqual(may("gone"), [true, false]);
  assert.deepEqual(may("owner", { ...helper, myRole: "owner" }), [true, true]);
});
