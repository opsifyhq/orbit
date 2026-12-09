/**
 * The Skills list's filters, sort and health, kept apart from the page so they can be
 * tested. Filters are read from and written to the URL, so a view can be linked and
 * survives the back button.
 */

export type UsageFilter = "all" | "used" | "unused";
export type SkillSort = "name" | "updated" | "usage";

export interface SkillListParams {
  q: string;
  usage: UsageFilter;
  team: string;
  access: string;
  sort: SkillSort;
}

export const DEFAULT_PARAMS: SkillListParams = { q: "", usage: "all", team: "all", access: "all", sort: "name" };

export const USAGE_LABEL: Record<UsageFilter, string> = { all: "All", used: "In use", unused: "Not used" };
export const SORT_LABEL: Record<SkillSort, string> = {
  name: "Name",
  updated: "Recently updated",
  usage: "Most used",
};
export const ACCESS_LABEL: Record<string, string> = { private: "Private", team: "Team", org: "Organization" };

const USAGE = new Set<string>(["all", "used", "unused"]);
const SORTS = new Set<string>(["name", "updated", "usage"]);
const ACCESS = new Set<string>(["all", "private", "team", "org"]);

interface Params {
  get(name: string): string | null;
}

export function readParams(params: Params): SkillListParams {
  const usage = params.get("usage") ?? "all";
  const sort = params.get("sort") ?? "name";
  const access = params.get("access") ?? "all";
  return {
    q: params.get("q") ?? "",
    usage: USAGE.has(usage) ? (usage as UsageFilter) : "all",
    team: params.get("team") || "all",
    access: ACCESS.has(access) ? access : "all",
    sort: SORTS.has(sort) ? (sort as SkillSort) : "name",
  };
}

/** The query string for `params`, leaving out defaults so a plain view has a plain URL. */
export function writeParams(params: SkillListParams): string {
  const query = new URLSearchParams();
  for (const key of ["q", "usage", "team", "access", "sort"] as const) {
    if (params[key] !== DEFAULT_PARAMS[key]) query.set(key, params[key]);
  }
  return query.toString();
}

/** How many of the secondary filters (team, access) are set; the Filters button shows it. */
export function secondaryFilterCount(params: SkillListParams): number {
  return Number(params.team !== "all") + Number(params.access !== "all");
}

export function hasAnyFilter(params: SkillListParams): boolean {
  return Boolean(params.q.trim()) || params.usage !== "all" || secondaryFilterCount(params) > 0;
}

export interface ListedSkill {
  id: string;
  slug: string;
  name: string;
  description: string;
  ownerTeamId?: string | null;
  visibility?: string;
  updatedAt: string;
}

/** Search, team and access: every filter except usage, which the segment counts split. */
export function matchesBase(skill: ListedSkill, params: SkillListParams): boolean {
  if (params.team === "none" && skill.ownerTeamId) return false;
  if (params.team !== "all" && params.team !== "none" && skill.ownerTeamId !== params.team) return false;
  if (params.access !== "all" && skill.visibility !== params.access) return false;
  const terms = params.q.toLowerCase().split(/\s+/).filter(Boolean);
  const haystack = `${skill.name} ${skill.slug} ${skill.description}`.toLowerCase();
  return terms.every((term) => haystack.includes(term));
}

/**
 * The rows to show and the segment counts. `usersOf` is only trusted when `usageKnown`:
 * until then the usage filter cannot be applied and there are no In use / Not used counts.
 */
export function listSkills<T extends ListedSkill>(
  skills: T[],
  params: SkillListParams,
  usersOf: (slug: string) => readonly unknown[],
  usageKnown: boolean,
): { visible: T[]; base: T[]; counts: Record<UsageFilter, number> | null } {
  const base = skills.filter((skill) => matchesBase(skill, params));
  const used = (skill: T) => usersOf(skill.slug).length > 0;
  const counts = usageKnown
    ? (() => {
        const inUse = base.filter(used).length;
        return { all: base.length, used: inUse, unused: base.length - inUse };
      })()
    : null;
  const filtered =
    params.usage === "all" || !usageKnown
      ? base
      : base.filter((skill) => (params.usage === "used" ? used(skill) : !used(skill)));
  return { visible: sortSkills(filtered, params.sort, usersOf), base, counts };
}

const byName = (a: ListedSkill, b: ListedSkill) =>
  a.name.localeCompare(b.name, undefined, { sensitivity: "base", numeric: true }) || a.slug.localeCompare(b.slug);

export function sortSkills<T extends ListedSkill>(
  skills: T[],
  sort: SkillSort,
  usersOf: (slug: string) => readonly unknown[],
): T[] {
  const sorted = [...skills];
  if (sort === "updated") {
    sorted.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt) || byName(a, b));
  } else if (sort === "usage") {
    sorted.sort((a, b) => usersOf(b.slug).length - usersOf(a.slug).length || byName(a, b));
  } else {
    sorted.sort(byName);
  }
  return sorted;
}

export type SkillHealth = "needs_description" | "unused" | "ready";

/**
 * What a person should know about a skill at a glance. A missing description comes first:
 * agents pick skills by description, so such a skill is never picked. "Not used" is only
 * claimed once usage is known.
 */
export function skillHealth(description: string, users: number, usageKnown: boolean): SkillHealth {
  if (!description.trim()) return "needs_description";
  if (usageKnown && users === 0) return "unused";
  return "ready";
}
