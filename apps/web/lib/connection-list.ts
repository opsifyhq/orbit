/**
 * The Connectors list's filters, sort, health and capability tally, kept apart from the
 * page so they can be tested. Filters live in the URL, so a view can be linked and
 * survives the back button.
 */

import { VISIBILITY_LABELS } from "./access.ts";

/**
 * How a connection stands. `blocked` is `expired` or `revoked`: the only statuses that
 * stop an agent using it. A failed check (`error`) is advisory; agents can still use it.
 */
export type ConnectionHealth = "blocked" | "error" | "unchecked" | "connected";
export type StatusFilter = "all" | ConnectionHealth;
export type ConnectionSort = "attention" | "name" | "checked";

export interface ConnectionListParams {
  q: string;
  status: StatusFilter;
  team: string;
  access: string;
  sort: ConnectionSort;
}

export const DEFAULT_PARAMS: ConnectionListParams = { q: "", status: "all", team: "all", access: "all", sort: "attention" };

export const STATUS_LABEL: Record<StatusFilter, string> = {
  all: "All",
  blocked: "Blocked",
  error: "Check failed",
  unchecked: "Not checked",
  connected: "Connected",
};
export const SORT_LABEL: Record<ConnectionSort, string> = {
  attention: "Needs attention",
  name: "Name",
  checked: "Recently checked",
};

const STATUSES = new Set<string>(Object.keys(STATUS_LABEL));
const SORTS = new Set<string>(Object.keys(SORT_LABEL));
const ACCESS = new Set<string>(["all", ...Object.keys(VISIBILITY_LABELS)]);

interface Params {
  get(name: string): string | null;
}

export function readParams(params: Params): ConnectionListParams {
  const status = params.get("status") ?? "all";
  const sort = params.get("sort") ?? "attention";
  const access = params.get("access") ?? "all";
  return {
    q: params.get("q") ?? "",
    status: STATUSES.has(status) ? (status as StatusFilter) : "all",
    team: params.get("team") || "all",
    access: ACCESS.has(access) ? access : "all",
    sort: SORTS.has(sort) ? (sort as ConnectionSort) : "attention",
  };
}

/** The query string for `params`, leaving out defaults so a plain view has a plain URL. */
export function writeParams(params: ConnectionListParams): string {
  const query = new URLSearchParams();
  for (const key of ["q", "status", "team", "access", "sort"] as const) {
    if (params[key] !== DEFAULT_PARAMS[key]) query.set(key, params[key]);
  }
  return query.toString();
}

/** How many of the secondary filters (team, access) are set; the Filters button shows it. */
export function secondaryFilterCount(params: ConnectionListParams): number {
  return Number(params.team !== "all") + Number(params.access !== "all");
}

export function hasAnyFilter(params: ConnectionListParams): boolean {
  return Boolean(params.q.trim()) || params.status !== "all" || secondaryFilterCount(params) > 0;
}

export interface ListedConnection {
  id: string;
  name: string;
  connectorName: string;
  connectorSlug: string;
  scopes: string[];
  status: string;
  hasCredential: boolean;
  lastCheckedAt?: string | null;
  ownerTeamId?: string | null;
  visibility?: string;
}

export function connectionHealth(connection: Pick<ListedConnection, "status" | "lastCheckedAt">): ConnectionHealth {
  if (connection.status === "expired" || connection.status === "revoked") return "blocked";
  if (connection.status === "error") return "error";
  // "active" only means usable; a recorded check is what earns "Connected".
  return connection.status === "active" && connection.lastCheckedAt ? "connected" : "unchecked";
}

/** Whether a service also works without a credential, from its connector's `auth` list. */
export function credentialOptional(auth: unknown): boolean {
  return Array.isArray(auth) && auth.includes("none");
}

/** Search, team and access: every filter except status, which the segment counts split. */
export function matchesBase(
  connection: ListedConnection,
  params: ConnectionListParams,
  scopeLabel: (scope: string) => string = (scope) => scope,
): boolean {
  if (params.team === "none" && connection.ownerTeamId) return false;
  if (params.team !== "all" && params.team !== "none" && connection.ownerTeamId !== params.team) return false;
  if (params.access !== "all" && connection.visibility !== params.access) return false;
  const terms = params.q.toLowerCase().split(/\s+/).filter(Boolean);
  const haystack =
    `${connection.name} ${connection.connectorName} ${connection.connectorSlug} ${connection.scopes.map(scopeLabel).join(" ")}`.toLowerCase();
  return terms.every((term) => haystack.includes(term));
}

/** The rows to show, and per-status counts within the search, team and access filters. */
export function listConnections<T extends ListedConnection>(
  connections: T[],
  params: ConnectionListParams,
  scopeLabel?: (scope: string) => string,
  /** Whether the connector with this slug works without a credential. */
  optionalCredential: (slug: string) => boolean = () => false,
): { visible: T[]; counts: Record<StatusFilter, number> } {
  const base = connections.filter((connection) => matchesBase(connection, params, scopeLabel));
  const counts: Record<StatusFilter, number> = { all: base.length, blocked: 0, error: 0, unchecked: 0, connected: 0 };
  for (const connection of base) counts[connectionHealth(connection)] += 1;
  const filtered =
    params.status === "all" ? base : base.filter((connection) => connectionHealth(connection) === params.status);
  return { visible: sortConnections(filtered, params.sort, optionalCredential), counts };
}

/** Lower comes first: what stops agents, then what may, then what is merely unknown. */
export function attentionRank(
  connection: ListedConnection,
  optionalCredential: (slug: string) => boolean = () => false,
): number {
  const health = connectionHealth(connection);
  if (health === "blocked") return 0;
  if (health === "error") return 1;
  if (!connection.hasCredential && !optionalCredential(connection.connectorSlug)) return 2;
  if (health === "unchecked") return 3;
  return 4;
}

const byName = (a: ListedConnection, b: ListedConnection) =>
  a.name.localeCompare(b.name, undefined, { sensitivity: "base", numeric: true }) || a.id.localeCompare(b.id);

export function sortConnections<T extends ListedConnection>(
  connections: T[],
  sort: ConnectionSort,
  optionalCredential?: (slug: string) => boolean,
): T[] {
  const sorted = [...connections];
  if (sort === "checked") {
    // Never checked sinks to the end.
    sorted.sort((a, b) => (b.lastCheckedAt ?? "").localeCompare(a.lastCheckedAt ?? "") || byName(a, b));
  } else if (sort === "attention") {
    sorted.sort((a, b) => attentionRank(a, optionalCredential) - attentionRank(b, optionalCredential) || byName(a, b));
  } else {
    sorted.sort(byName);
  }
  return sorted;
}

/** What a capability can do. `unknown` is a capability the catalogue does not describe. */
export type EffectGroup = "external" | "write" | "read" | "unknown";

/** Riskiest first, so a summary leads with what can be noticed outside ORBIT. */
export const EFFECT_ORDER: EffectGroup[] = ["external", "write", "read", "unknown"];

/** One wording for effects everywhere on the Connectors pages. */
export const EFFECT_NAME: Record<EffectGroup, string> = {
  external: "publish or send",
  write: "change data",
  read: "read only",
  unknown: "unknown effect",
};

export function effectGroup(effect: string | null | undefined): EffectGroup {
  if (effect === "external_side_effect") return "external";
  if (effect === "write") return "write";
  if (effect === "read" || effect === "none") return "read";
  return "unknown";
}

export type EffectTally = Record<EffectGroup, number>;

export function tallyEffects(effects: Array<string | null | undefined>): EffectTally {
  const tally: EffectTally = { external: 0, write: 0, read: 0, unknown: 0 };
  for (const effect of effects) tally[effectGroup(effect)] += 1;
  return tally;
}

/** "1 publish or send · 2 read only", riskiest first; empty when nothing is counted. */
export function tallySummary(tally: EffectTally): string {
  return EFFECT_ORDER.filter((group) => tally[group] > 0)
    .map((group) => `${tally[group]} ${EFFECT_NAME[group]}`)
    .join(" · ");
}
