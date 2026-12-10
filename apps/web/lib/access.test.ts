import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { ALL_PERMISSIONS, BUILTIN_ROLE_PERMISSIONS, PERMISSION_LABELS, teamRoleLabel } from "./access.ts";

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

test("access-team roles never reuse an organization role name", () => {
  assert.deepEqual(["lead", "member", "viewer"].map(teamRoleLabel), ["Manager", "Contributor", "Read-only"]);
});
