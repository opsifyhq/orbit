import { canReviewIncidents, hasPermission } from "./access.ts";

/** One page of the app that has a place in the navigation. */
export interface NavPage {
  href: string;
  /** The page's own name: its title, and how search lists it. */
  label: string;
  /** A shorter name for its tab, where the entry above already says the rest. */
  tab?: string;
  /** Extra words the command palette matches on. */
  keywords?: string;
  /**
   * What the page needs. A role without it cannot use the page at all, so its tab and its
   * search result are left out. Editing is checked separately on the page.
   */
  permission?: string;
  /** Extra checks for pages that require more than a single permission. */
  visible?: (permissions: readonly string[] | undefined, role?: string) => boolean;
  /** Other addresses that belong to this page and do not start with `href`. */
  also?: string[];
  /** Pages of its own that show the entry's tabs too (Access: teams, roles, policy). */
  sections?: string[];
}

/** One entry of the menu. An entry with more than one page shows them as tabs. */
export interface NavEntry {
  id: string;
  label: string;
  /** Set apart from the daily entries. */
  secondary?: boolean;
  /** The page the entry opens for a role that lacks `without`. Everyone else gets the first page. */
  opens?: { without: string; href: string };
  pages: NavPage[];
}

/** An entry as one role sees it. */
export interface MenuEntry extends NavEntry {
  /** The page the entry opens. */
  href: string;
}

/**
 * The menu follows what people do, not what ORBIT stores: see what happened, decide what
 * is waiting, shape the agents, give them access. Everything set up once is in Settings.
 * A new page joins an entry as a tab; it does not become an entry (#966).
 */
export const NAV_ENTRIES: NavEntry[] = [
  {
    id: "overview",
    label: "Overview",
    pages: [{ href: "/", label: "Overview", keywords: "dashboard home status" }],
  },
  {
    id: "executions",
    label: "Executions",
    pages: [
      { href: "/executions", permission: "executions:read", label: "Executions", keywords: "runs history logs stop cancel run" },
      { href: "/agent-teams/runs", permission: "harnesses:read", label: "Team runs", keywords: "executions agent teams history pipeline" },
      { href: "/schedules", permission: "agents:read", label: "Schedules", keywords: "cron triggers repeat recurring every morning daily next run pause" },
    ],
  },
  {
    id: "review",
    label: "Review",
    pages: [
      { href: "/approvals", label: "Approvals", keywords: "review pending human approve reject decide permission", permission: "approvals:decide" },
      // Someone who proposed a change can still reach it from the agent or skill.
      { href: "/changes", permission: "approvals:decide", visible: (permissions) => hasPermission(permissions, "agents:read"), label: "Changes", keywords: "proposals review restore rollback versions diff" },
      {
        href: "/work/kubernetes/incidents",
        label: "Incident review",
        keywords: "kubernetes k8s deployments reports evidence",
        visible: canReviewIncidents,
      },
    ],
  },
  {
    id: "agents",
    label: "Agents",
    pages: [
      { href: "/agents", permission: "agents:read", label: "Agents", keywords: "definitions agent studio guided setup stop pause rename archive delete agent budget limits cost timeout", also: ["/composer"] },
      { href: "/agent-teams", permission: "harnesses:read", label: "Agent teams", keywords: "pipeline orchestration" },
      { href: "/skills", permission: "agents:read", label: "Skills", keywords: "skill.md packages" },
    ],
  },
  {
    id: "connections",
    label: "Connections",
    pages: [
      { href: "/connections", permission: "connections:read", label: "Connections", keywords: "connectors integrations github gitlab telegram webhook" },
      { href: "/models", permission: "providers:read", label: "Model providers", keywords: "models llm openai gateway" },
      { href: "/outputs", permission: "settings:read", label: "Notifications", keywords: "outputs notify slack mattermost telegram webhook email" },
    ],
  },
  {
    id: "settings",
    label: "Settings",
    secondary: true,
    // Workers is for whoever sets them up; the others would land on buttons they cannot use.
    opens: { without: "settings:write", href: "/settings" },
    pages: [
      {
        href: "/workers",
        permission: "harnesses:read",
        label: "Workers",
        keywords: "setups profiles launches docker kubernetes infrastructure",
        sections: ["/harnesses", "/environments"],
      },
      {
        href: "/access",
        permission: "members:read",
        label: "Access",
        keywords: "people members users invite deactivate access teams roles rbac permissions isolation sharing",
        sections: ["/access/teams", "/access/roles", "/access/policy"],
      },
      {
        href: "/settings",
        label: "General settings",
        tab: "General",
        keywords: "policies default harness auto mode self learning change review demo data",
        permission: "settings:read",
      },
      {
        href: "/settings/sign-in",
        label: "Sign-in",
        keywords: "settings oidc sso single login password",
        // Reading the sign-in settings needs settings:write (GET /settings/oidc).
        permission: "settings:write",
      },
      {
        href: "/settings/installation",
        label: "License and installation",
        keywords: "settings version seats usage platform",
        permission: "settings:read",
      },
      { href: "/logs", label: "Audit log", keywords: "logs audit activity history changes events", permission: "audit:read" },
    ],
  },
  // Always in view (#950 U8).
  {
    id: "help",
    label: "Documentation",
    secondary: true,
    pages: [{ href: "/documentation", label: "Documentation", keywords: "docs handbook help guide manual" }],
  },
];

/** Reached from the user menu. Search finds them by name; the menu does not list them. */
export const ACCOUNT_PAGES: NavPage[] = [
  { href: "/account", label: "Your account", keywords: "profile me theme sign out sessions password" },
  { href: "/account#tokens", label: "API tokens", keywords: "account personal access token key mcp" },
];

/** The pages inside Workers. Each is a page of its own that search finds by name. */
export const WORKER_PAGES: NavPage[] = [
  { href: "/workers", permission: "harnesses:read", label: "Workers" },
  { href: "/harnesses", permission: "harnesses:read", label: "Harnesses", keywords: "adapters opencode pi mock claude" },
  { href: "/environments", permission: "settings:read", label: "Worker variables", keywords: "env variables environments" },
];

export function workerPagesFor(permissions: readonly string[] | undefined): NavPage[] {
  return WORKER_PAGES.filter((page) => !page.permission || hasPermission(permissions, page.permission));
}

/** Which reads may power the shell, including already cached data after a role change. */
export function shellReads(permissions: readonly string[] | undefined) {
  const agents = hasPermission(permissions, "agents:read");
  const executions = hasPermission(permissions, "executions:read");
  const harnesses = hasPermission(permissions, "harnesses:read");
  const connections = hasPermission(permissions, "connections:read");
  const providers = hasPermission(permissions, "providers:read");
  const settings = hasPermission(permissions, "settings:read");
  return {
    agents, executions, harnesses, connections, providers, settings,
    activity: agents && executions,
    setup: harnesses && connections && providers && settings,
  };
}

/** What "Start work" needs: it starts an execution. */
export const START_WORK_PERMISSION = "executions:create";

export function isActivePath(pathname: string, href: string): boolean {
  if (href === "/") return pathname === "/";
  return pathname === href || pathname.startsWith(`${href}/`);
}

/** The "Start work" composer. "/workers" is a different page. */
export function isWorkPath(pathname: string): boolean {
  return isActivePath(pathname, "/work") && !isActivePath(pathname, "/work/kubernetes/incidents");
}

/**
 * The entry and page an address belongs to. The longest address wins, so a team run
 * (`/agent-teams/runs/…`) is under Executions and a team (`/agent-teams/…`) under Agents.
 */
export function locate(pathname: string): { entry: NavEntry; page: NavPage } | undefined {
  let found: { entry: NavEntry; page: NavPage } | undefined;
  let longest = -1;
  for (const entry of NAV_ENTRIES) {
    for (const page of entry.pages) {
      for (const href of [page.href, ...(page.also ?? []), ...(page.sections ?? [])]) {
        if (href.length > longest && isActivePath(pathname, href)) {
          found = { entry, page };
          longest = href.length;
        }
      }
    }
  }
  return found;
}

/**
 * The menu a set of permissions can use, with only the pages it can open. Before the
 * permissions are known (`undefined`) whatever needs one stays out, so it never appears and
 * then vanishes.
 */
export function navEntriesFor(permissions: readonly string[] | undefined, role?: string): MenuEntry[] {
  const allowed = (permission?: string) => !permission || hasPermission(permissions, permission);
  return NAV_ENTRIES.map((entry) => ({
    ...entry,
    pages: entry.pages.filter((page) => allowed(page.permission) && (!page.visible || page.visible(permissions, role))),
  }))
    .filter((entry) => entry.pages.length > 0)
    .map((entry) => {
      const other = entry.opens && !allowed(entry.opens.without) ? entry.opens.href : undefined;
      const page = entry.pages.find((item) => item.href === other) ?? entry.pages[0];
      // When the namesake page is unavailable, name the destination users can actually open.
      const label = ["agents", "executions", "connections"].includes(entry.id) ? page.label : entry.label;
      return { ...entry, label, href: page.href };
    });
}

/**
 * The tabs to show at an address: the pages of its entry, on the pages themselves. A page
 * about one thing (an agent, a run, an editor) has its own way back and shows none.
 */
export function tabsFor(
  pathname: string,
  permissions: readonly string[] | undefined,
  role?: string,
): { entry: NavEntry; page: NavPage } | undefined {
  const here = locate(pathname);
  if (!here) return undefined;
  if (pathname !== here.page.href && !here.page.sections?.includes(pathname)) return undefined;
  const entry = navEntriesFor(permissions, role).find((item) => item.id === here.entry.id);
  if (!entry || entry.pages.length < 2 || !entry.pages.includes(here.page)) return undefined;
  return { entry, page: here.page };
}

/** Keep the first slot ready when a search has no results yet. */
export function commandCursor(index: number, count: number): number {
  return Math.max(0, Math.min(index, count - 1));
}

/** Every page search can jump to, with the entry it is under when that has another name. */
export function searchPagesFor(permissions: readonly string[] | undefined, role?: string): { page: NavPage; under?: string }[] {
  const menu = navEntriesFor(permissions, role).flatMap((entry) =>
    entry.pages.map((page) => {
      const under = page.label === entry.label ? undefined : entry.label;
      return { page, under };
    }),
  );
  const workers = workerPagesFor(permissions)
    .filter((page) => page.href !== "/workers")
    .map((page) => ({ page, under: "Settings" }));
  return [...menu, ...workers, ...ACCOUNT_PAGES.map((page) => ({ page, under: page.href === "/account" ? undefined : "Your account" }))];
}

/** Pages inside a tab that have a name of their own, for the browser title. */
const PAGE_TITLES: Record<string, string> = {
  "/access": "People",
  "/access/teams": "Access teams",
  "/access/roles": "Roles",
  "/access/policy": "Access policy",
  "/settings/auto-mode": "Auto mode",
  "/settings/tool-policies": "Tool policies",
  "/settings/self-learning": "Self-learning",
};

/** The name of the page at an address, for its title. Undefined outside the navigation. */
export function pageNameAt(pathname: string): string | undefined {
  if (isWorkPath(pathname)) return "Start work";
  // Reached from the user menu, not the menu.
  if (pathname === "/account") return "Your account";
  const own = PAGE_TITLES[pathname];
  if (own) return own;
  const inner = WORKER_PAGES.find((page) => isActivePath(pathname, page.href));
  return inner?.label ?? locate(pathname)?.page.label;
}

/**
 * The four places in the phone's bottom bar, by entry id; "work" is Start work. The ones
 * after the fourth step in when a role cannot use an earlier one.
 */
const MOBILE_PRIMARY = ["overview", "executions", "review", "agents", "work", "connections"];

export function mobilePrimaryFor(permissions: readonly string[] | undefined, role?: string): string[] {
  const usable = new Set(navEntriesFor(permissions, role).map((entry) => entry.id));
  if (hasPermission(permissions, START_WORK_PERMISSION)) usable.add("work");
  // Until the permissions are known, only the usual four are candidates, so a place does
  // not step in and then step out again.
  const candidates = permissions ? MOBILE_PRIMARY : MOBILE_PRIMARY.slice(0, 4);
  return candidates.filter((id) => usable.has(id)).slice(0, 4);
}

/** What the menu counts, live. */
export interface NavSignals {
  pendingApprovals: number;
  /** Change proposals waiting for review (#86). */
  pendingChanges: number;
  runningExecutions: number;
  queuedExecutions: number;
  /** Known to be true: the worker list was read and nobody is online. */
  noWorkerOnline: boolean;
}

/** Where an entry leads now: Review opens on Changes when only changes wait. */
export function entryHref(entry: MenuEntry, signals: NavSignals): string {
  if (entry.id !== "review" || waitingOn(["/approvals"], signals) > 0) return entry.href;
  const waits = entry.pages.find((page) => waitingOn([page.href], signals) > 0);
  return waits?.href ?? entry.href;
}

/** How many things wait for a decision: on one page, or on every page of an entry. */
export function waitingOn(hrefs: readonly string[], signals: NavSignals): number {
  return (
    (hrefs.includes("/approvals") ? signals.pendingApprovals : 0) +
    (hrefs.includes("/changes") ? signals.pendingChanges : 0)
  );
}
