/**
 * Access vocabulary shared by People, Access teams, Roles and Policy. Organization roles
 * (owner, admin, operator, viewer, custom) and access-team roles (lead, member, viewer) are
 * different things, so team roles get their own labels that never reuse an org role name.
 * The stored values stay `lead` / `member` / `viewer`.
 */

export const TEAM_ROLES = [
  {
    value: "lead",
    label: "Manager",
    hint: "Uses and manages the team's resources and its membership. Changing who can see them also needs a role that can change settings.",
  },
  {
    value: "member",
    label: "Contributor",
    hint: "Sees and runs the team's resources; cannot change access or membership.",
  },
  {
    value: "viewer",
    label: "Read-only",
    hint: "Sees the team's resources for review; cannot run or manage them.",
  },
] as const;

export type TeamRole = (typeof TEAM_ROLES)[number]["value"];

/** The role a new team member gets unless someone picks another. */
export const DEFAULT_TEAM_ROLE: TeamRole = "member";

export function teamRoleLabel(role: string): string {
  return TEAM_ROLES.find((item) => item.value === role)?.label ?? role;
}

export const ORG_ROLE_LABELS: Record<string, string> = {
  owner: "Owner",
  admin: "Admin",
  operator: "Operator",
  viewer: "Viewer",
};

/** Built-in org roles show their label; custom roles show their stored name unchanged. */
export function orgRoleLabel(role: string): string {
  return ORG_ROLE_LABELS[role] ?? role;
}

export const ORG_ROLE_HINTS: Record<string, string> = {
  owner: "Everything, including people, roles and installation-wide settings.",
  admin: "Manages agents, connections, model providers and people and decides approvals; cannot manage workers, notifications, agent teams or settings, or make Owners.",
  operator: "Builds and runs agents and manages connections and triggers; cannot decide approvals or manage workers, notifications, agent teams or settings.",
  viewer: "Sees agents, runs and results; changes nothing.",
};

/** Builtin org roles in the order they are offered: most to least powerful. */
export const BUILTIN_ORG_ROLES = ["owner", "admin", "operator", "viewer"] as const;

/** What a principal may do with a resource, in words (API: view / use / manage). */
export const ACCESS_LEVEL_LABELS: Record<string, string> = {
  view: "Can view",
  use: "Can run",
  manage: "Can manage",
};

export function accessLevelLabel(level: string): string {
  return ACCESS_LEVEL_LABELS[level] ?? level;
}

export const VISIBILITY_LABELS: Record<string, string> = {
  private: "Private",
  team: "Team",
  org: "Organization",
};

export function visibilityLabel(value: string): string {
  return VISIBILITY_LABELS[value] ?? value;
}

export const VISIBILITY_RULES = [
  { value: "private", label: "Private", detail: "Its owner, the Managers of the owning access team, and organization owners and admins." },
  { value: "team", label: "Team", detail: "Members of the owning access team, plus organization owners and admins." },
  {
    value: "org",
    label: "Organization",
    detail: "Everyone in the organization, unless strict team isolation limits it to the owning team.",
  },
] as const;

export const PERMISSION_LABELS: Record<string, string> = {
  "agents:read": "View agents",
  "agents:write": "Create and edit agents",
  "executions:read": "View executions",
  "executions:create": "Start executions",
  "executions:cancel": "Cancel executions",
  "approvals:decide": "Decide approvals",
  "harnesses:read": "View harnesses",
  "providers:read": "View model providers",
  "providers:write": "Manage model providers",
  "connections:read": "View connections",
  "connections:write": "Manage connections",
  "triggers:write": "Manage triggers",
  "settings:read": "View settings",
  "settings:write": "Change installation settings",
  "members:read": "View people and access teams",
  "members:write": "Add, deactivate and change people",
  "audit:read": "View the audit log",
};

export function permissionLabel(permission: string): string {
  return PERMISSION_LABELS[permission] ?? permission;
}

/** Permission groups for the custom role editor, so the checkboxes read as three choices. */
export const PERMISSION_GROUPS = [
  { label: "Agents and runs", permissions: ["agents:read", "agents:write", "executions:read", "executions:create", "executions:cancel", "approvals:decide", "triggers:write"] },
  { label: "Models, harnesses and connections", permissions: ["harnesses:read", "providers:read", "providers:write", "connections:read", "connections:write"] },
  { label: "Administration", permissions: ["settings:read", "settings:write", "members:read", "members:write", "audit:read"] },
] as const;

/** Where each Access area lives; links between the areas use these. */
export const ACCESS_ROUTES = {
  people: "/access",
  person: (id: string) => `/access/people/${id}`,
  teams: "/access/teams",
  team: (id: string, tab?: string) => `/access/teams/${id}${tab ? `#${tab}` : ""}`,
  roles: "/access/roles",
  policy: "/access/policy",
} as const;

/** Handbook pages the Access area links to. */
export const ACCESS_DOCS = {
  accessTeams: "/documentation/guide/access-teams",
  licensing: "/documentation/guide/licensing",
} as const;

/** The access team every person starts in. Its wide default reach is by design. */
export const DEFAULT_TEAM_SLUG = "default";

/** It cannot be picked, left or deleted by hand. */
export const isDefaultTeam = (team: { slug: string } | undefined) => team?.slug === DEFAULT_TEAM_SLUG;

/**
 * Resource types an access team can own, in display order, as the team resources API
 * names them (`type`), with the matching key of its summary counts.
 */
export const TEAM_RESOURCE_TYPES = [
  { value: "agents", label: "Agents", countKey: "agents" },
  { value: "agent_teams", label: "Agent teams", countKey: "agentTeams" },
  { value: "skills", label: "Skills", countKey: "skills" },
  { value: "connections", label: "Connections", countKey: "connections" },
  { value: "providers", label: "Model providers", countKey: "providers" },
  { value: "env_mappings", label: "Worker variables", countKey: "envMappings" },
  { value: "worker_profiles", label: "Worker setups", countKey: "workerProfiles" },
  { value: "triggers", label: "Triggers", countKey: "triggers" },
  { value: "tool_policies", label: "Tool policies", countKey: "toolPolicies" },
] as const;

export function teamResourceTypeLabel(value: string): string {
  return TEAM_RESOURCE_TYPES.find((item) => item.value === value)?.label ?? value;
}

/** What a trigger starts. */
export type TriggerTarget = { agentId?: string | null; agentTeamId?: string | null };

/** The page that shows a resource of an access team, or null when it has none of its own. */
export function teamResourceHref(type: string, id: string, trigger?: TriggerTarget): string | null {
  switch (type) {
    case "agents":
      return `/agents/${id}`;
    case "agent_teams":
      return `/agent-teams/${id}`;
    case "skills":
      return `/skills/${id}`;
    case "connections":
      return `/connections/${id}`;
    case "providers":
      return `/models/${id}`;
    case "env_mappings":
      return `/environments/${id}`;
    case "worker_profiles":
      return `/workers?edit=${id}`;
    case "tool_policies":
      return "/settings/tool-policies";
    case "triggers":
      if (trigger?.agentId) return `/agents/${trigger.agentId}`;
      return trigger?.agentTeamId ? `/agent-teams/${trigger.agentTeamId}` : null;
    default:
      return null;
  }
}

/**
 * The IdP groups that sync membership of the access team `slug` at sign-in, from the OIDC
 * `teamGroups` map (group → `slug` or `slug:role`).
 */
export function idpGroupsForTeam(
  teamGroups: Readonly<Record<string, string>> | null | undefined,
  slug: string,
): { group: string; role: string | null }[] {
  return Object.entries(teamGroups ?? {})
    .map(([group, value]) => {
      const [team, role] = value.split(":").map((part) => part.trim());
      return { group, team, role: role || null };
    })
    .filter((entry) => entry.team === slug)
    .map(({ group, role }) => ({ group, role }));
}

/** Every permission, in the order the role editor and comparisons list them. */
export const ALL_PERMISSIONS: readonly string[] = PERMISSION_GROUPS.flatMap((group) => group.permissions);

/**
 * What each built-in org role grants. The API does not list these, so this mirrors
 * `Permission::allows` in `crates/orbit-security/src/permissions.rs`; change both together.
 */
export const BUILTIN_ROLE_PERMISSIONS: Record<(typeof BUILTIN_ORG_ROLES)[number], readonly string[]> = {
  owner: ALL_PERMISSIONS,
  admin: ALL_PERMISSIONS.filter((permission) => permission !== "settings:write"),
  operator: [
    "agents:read",
    "agents:write",
    "executions:read",
    "executions:create",
    "executions:cancel",
    "harnesses:read",
    "providers:read",
    "connections:read",
    "connections:write",
    "triggers:write",
    "settings:read",
    "members:read",
  ],
  viewer: [
    "agents:read",
    "executions:read",
    "harnesses:read",
    "providers:read",
    "connections:read",
    "settings:read",
    "members:read",
  ],
};

/** True when a permission set covers `permission` (`*` grants everything). */
export function hasPermission(held: readonly string[] | undefined, permission: string): boolean {
  return Boolean(held && (held.includes("*") || held.includes(permission)));
}

/**
 * True when a permission set holds every permission: what the API calls full authority,
 * needed for installation-wide security switches (team isolation, OIDC trust settings).
 */
export function hasFullAuthority(held: readonly string[] | undefined): boolean {
  return ALL_PERMISSIONS.every((permission) => hasPermission(held, permission));
}

/**
 * "Can this role…?" in plain words: an everyday action and the permission the API checks
 * for it. The Roles tab and `docs/guide/rbac.md` show this table; the answers come from
 * `BUILTIN_ROLE_PERMISSIONS`, so they cannot drift from the roles.
 */
export const ROLE_ABILITIES = [
  { action: "Create and edit agents", permission: "agents:write" },
  { action: "Run agents", permission: "executions:create" },
  { action: "Approve actions", permission: "approvals:decide" },
  { action: "Add people", permission: "members:write" },
  { action: "Add connections", permission: "connections:write" },
  { action: "Add model providers", permission: "providers:write" },
  { action: "Build agent teams", permission: "settings:write" },
  { action: "Manage workers", permission: "settings:write" },
  { action: "Set up notifications", permission: "settings:write" },
  { action: "Change settings", permission: "settings:write" },
  { action: "Read the audit log", permission: "audit:read" },
] as const;

export type BuiltinOrgRole = (typeof BUILTIN_ORG_ROLES)[number];

/** Whether a built-in role holds `permission`. */
export function builtinRoleCan(role: BuiltinOrgRole, permission: string): boolean {
  return hasPermission(BUILTIN_ROLE_PERMISSIONS[role], permission);
}

/** `ROLE_ABILITIES` with a yes or no per built-in role, in `BUILTIN_ORG_ROLES` order. */
export function roleAbilityTable(): { action: string; permission: string; can: Record<BuiltinOrgRole, boolean> }[] {
  return ROLE_ABILITIES.map(({ action, permission }) => ({
    action,
    permission,
    can: Object.fromEntries(
      BUILTIN_ORG_ROLES.map((role) => [role, builtinRoleCan(role, permission)]),
    ) as Record<BuiltinOrgRole, boolean>,
  }));
}

/** The choice "No owning team" in the dialog; an empty choice leaves the owner as it is. */
export const NO_OWNER_TEAM = "__none";

/**
 * The request for "Change access" on a selection. It names only what the person chose, so
 * the API keeps the rest of each item. Null when there is nothing to save yet.
 */
export function bulkAccessChange(ids: string[], visibility: string, owner: string) {
  const team = owner === NO_OWNER_TEAM ? "" : owner;
  if (!ids.length || (!visibility && !owner) || (visibility === "team" && !team)) return null;
  return {
    ids,
    ...(visibility ? { visibility } : {}),
    ...(team ? { ownerTeamId: team } : {}),
    ...(owner === NO_OWNER_TEAM ? { clearOwnerTeam: true } : {}),
  };
}

/** The signed-in person, for what they may do with somebody's organization role. */
export type RoleContext = {
  myRole?: string;
  permissions: readonly string[];
  customRoles: ReadonlyArray<{ name: string; permissions: readonly string[] }>;
};

/** Whether the signed-in person holds all that `role` gives, or null when the role is not known. */
function holdsRole(role: string, { permissions, customRoles }: RoleContext): boolean | null {
  const needed =
    role in BUILTIN_ROLE_PERMISSIONS
      ? BUILTIN_ROLE_PERMISSIONS[role as BuiltinOrgRole]
      : customRoles.find((item) => item.name === role)?.permissions;
  if (!needed) return null;
  return needed.every((permission) =>
    permission === "*" ? permissions.includes("*") : hasPermission(permissions, permission),
  );
}

/**
 * Mirrors the API's role ceiling so the pickers do not offer what the server refuses: only an
 * owner grants Owner, and nobody grants a role with a permission they lack.
 */
export function canGrantRole(role: string, context: RoleContext): boolean {
  if (context.myRole === "owner") return true;
  return role !== "owner" && holdsRole(role, context) === true;
}

/**
 * Whether the signed-in person may change the role of somebody who has `role`, deactivate or
 * reactivate them. The API refuses a role with permissions they lack; a role that no longer
 * exists has none.
 */
export function canActOn(person: { role: string }, context: RoleContext): boolean {
  if (context.myRole === "owner") return true;
  return person.role !== "owner" && holdsRole(person.role, context) !== false;
}

/** The incident API requires both organization administration and the effective audit grant. */
export function canReviewIncidents(permissions: readonly string[] | undefined, role?: string): boolean {
  return (role === "owner" || role === "admin") && hasPermission(permissions, "audit:read");
}
