/**
 * The Agents list's filters and sort, kept apart from the page so they can be tested.
 * Filters are read from and written to the URL, so a view can be linked and survives the
 * back button. The API filters; the page sorts what it loaded.
 */

import { visibilityLabel, VISIBILITY_LABELS } from "./access.ts";
import type { ListPage } from "./all-pages.ts";

export type AgentStatusFilter = "current" | "attention" | "active" | "draft" | "paused" | "archived";
export type AgentSort = "name" | "updated" | "last_run";

export interface AgentListParams {
  q: string;
  status: AgentStatusFilter;
  team: string;
  access: string;
  sort: AgentSort;
}

export const DEFAULT_PARAMS: AgentListParams = {
  q: "",
  status: "current",
  team: "all",
  access: "all",
  sort: "name",
};

// "All" means every agent still in use. Drafts are included on purpose: a freshly
// created agent is a draft and must be visible where its author looks.
export const STATUS_LABEL: Record<AgentStatusFilter, string> = {
  current: "All",
  attention: "Needs attention",
  active: "Active",
  draft: "Draft",
  paused: "Paused",
  archived: "Archived",
};

export const SORT_LABEL: Record<AgentSort, string> = {
  name: "Name",
  updated: "Recently updated",
  last_run: "Last run",
};


const STATUSES = new Set<string>(Object.keys(STATUS_LABEL));
const SORTS = new Set<string>(Object.keys(SORT_LABEL));
const ACCESS = new Set<string>(["all", ...Object.keys(VISIBILITY_LABELS)]);

interface Params {
  get(name: string): string | null;
}

export function readParams(params: Params): AgentListParams {
  const status = params.get("status") ?? DEFAULT_PARAMS.status;
  const sort = params.get("sort") ?? DEFAULT_PARAMS.sort;
  const access = params.get("access") ?? "all";
  return {
    q: params.get("q") ?? "",
    status: STATUSES.has(status) ? (status as AgentStatusFilter) : DEFAULT_PARAMS.status,
    team: params.get("team") || "all",
    access: ACCESS.has(access) ? access : "all",
    sort: SORTS.has(sort) ? (sort as AgentSort) : DEFAULT_PARAMS.sort,
  };
}

/** The query string for `params`, leaving out defaults so a plain view has a plain URL. */
export function writeParams(params: AgentListParams): string {
  const query = new URLSearchParams();
  for (const key of ["q", "status", "team", "access", "sort"] as const) {
    const value = key === "q" ? params.q.trim() : params[key];
    if (value !== DEFAULT_PARAMS[key]) query.set(key, value);
  }
  return query.toString();
}

/** How many of the secondary filters (team, access) are set; the Filters button shows it. */
export function secondaryFilterCount(params: AgentListParams): number {
  return Number(params.team !== "all") + Number(params.access !== "all");
}

export function hasAnyFilter(params: AgentListParams): boolean {
  return Boolean(params.q.trim()) || params.status !== "current" || secondaryFilterCount(params) > 0;
}

/** Search, team and access as `GET /api/v1/agents/counts` takes them. */
export function countQuery(params: AgentListParams): { q?: string; team?: string; visibility?: string } {
  return {
    q: params.q.trim() || undefined,
    team: params.team === "all" ? undefined : params.team,
    visibility: params.access === "all" ? undefined : params.access,
  };
}

/** Every filter as `GET /api/v1/agents` takes them. "Needs attention" leaves out archived agents. */
export function listQuery(params: AgentListParams) {
  return {
    ...countQuery(params),
    status: params.status === "attention" ? "current" : params.status,
    attention: params.status === "attention" ? true : undefined,
  };
}

/** "“deploy”, Paused, team QA, Private access": every active filter, in words. */
export function describeFilters(params: AgentListParams, teamName: (id: string) => string): string[] {
  return [
    params.q.trim() ? `“${params.q.trim()}”` : null,
    params.status !== "current" ? STATUS_LABEL[params.status] : null,
    params.team === "none" ? "no access team" : params.team !== "all" ? `team ${teamName(params.team)}` : null,
    params.access !== "all" ? `${visibilityLabel(params.access)} access` : null,
  ].filter((part): part is string => Boolean(part));
}

export interface SortableAgent {
  name: string;
  slug?: string;
  updatedAt: string;
  activity?: { lastRun?: { at: string } | null } | null;
}

const byName = (a: SortableAgent, b: SortableAgent) =>
  a.name.localeCompare(b.name, undefined, { sensitivity: "base", numeric: true }) ||
  (a.slug ?? "").localeCompare(b.slug ?? "");

/** Sorts a copy. "Last run" puts agents that never ran last. */
export function sortAgents<T extends SortableAgent>(agents: readonly T[], sort: AgentSort): T[] {
  const sorted = [...agents];
  if (sort === "updated") {
    sorted.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt) || byName(a, b));
  } else if (sort === "last_run") {
    const at = (agent: T) => agent.activity?.lastRun?.at ?? "";
    sorted.sort((a, b) => at(b).localeCompare(at(a)) || byName(a, b));
  } else {
    sorted.sort(byName);
  }
  return sorted;
}

/**
 * Said beside a list of agents that stops before the last one; null for a complete list. An
 * agent that such a list does not have may well exist, so nothing may be concluded from it.
 */
export function partialAgents(page: ListPage<unknown> | undefined): string | null {
  return partialList(page, "agents");
}

/** The same sentence for another kind of item, in the plural. */
export function partialList(page: ListPage<unknown> | undefined, noun: string): string | null {
  return page?.nextCursor ? `Only the first ${page.items.length} of ${page.total} ${noun} are listed here.` : null;
}

/** Chosen ids the list does not have, so deleted or not visible; unknown while the list is partial. */
export function missingChoices(
  chosen: readonly string[],
  listed: readonly { slug: string }[],
  partial = false,
): string[] {
  return partial ? [] : chosen.filter((slug) => !listed.some((item) => item.slug === slug));
}
