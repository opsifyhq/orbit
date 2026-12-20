import {
  Activity,
  BookOpen,
  Bot,
  Boxes,
  Cable,
  Cpu,
  Gauge,
  GitPullRequestArrow,
  LifeBuoy,
  Megaphone,
  ScrollText,
  Server,
  Settings,
  ShieldCheck,
  Terminal,
  UsersRound,
  Workflow,
  type LucideIcon,
} from "lucide-react";

import { hasPermission } from "@/lib/access";
import { pageTitle } from "@/lib/page-title";

export interface NavItem {
  href: string;
  label: string;
  icon: LucideIcon;
  /** Extra words the command palette matches on. */
  keywords?: string;
  /**
   * What the page's own list needs. A role without it cannot use the page at all, so the
   * entry is left out. Pages a role can read but not change carry none.
   */
  permission?: string;
}

export interface NavGroup {
  id: string;
  label: string | null;
  items: NavItem[];
}

/**
 * Navigation follows the operator's questions, in order of how often they are asked:
 * what is happening → what do my agents look like → what can they reach → where do
 * they run → who may do what.
 */
export const NAV_GROUPS: NavGroup[] = [
  {
    id: "operate",
    label: null,
    items: [
      { href: "/", label: "Overview", icon: Gauge, keywords: "dashboard home status" },
      { href: "/executions", label: "Executions", icon: Activity, keywords: "runs history logs" },
      { href: "/approvals", label: "Approvals", icon: ShieldCheck, keywords: "review pending human", permission: "approvals:decide" },
      { href: "/changes", label: "Changes", icon: GitPullRequestArrow, keywords: "proposals review restore rollback versions diff" },
    ],
  },
  {
    id: "build",
    label: "Build",
    items: [
      { href: "/agents", label: "Agents", icon: Bot, keywords: "definitions agent studio guided setup" },
      { href: "/agent-teams", label: "Agent teams", icon: Workflow, keywords: "pipeline orchestration" },
      { href: "/skills", label: "Skills", icon: BookOpen, keywords: "skill.md packages" },
    ],
  },
  {
    id: "connect",
    label: "Connect",
    items: [
      { href: "/connections", label: "Connections", icon: Cable, keywords: "connectors integrations github gitlab telegram webhook" },
      { href: "/models", label: "Model providers", icon: Boxes, keywords: "models llm openai gateway" },
      { href: "/outputs", label: "Notifications", icon: Megaphone, keywords: "outputs notify slack mattermost telegram webhook email" },
    ],
  },
  {
    id: "infrastructure",
    label: "Infrastructure",
    items: [
      { href: "/workers", label: "Workers", icon: Server, keywords: "setups profiles launches docker kubernetes" },
      { href: "/harnesses", label: "Harnesses", icon: Cpu, keywords: "adapters opencode pi mock claude" },
      { href: "/environments", label: "Worker variables", icon: Terminal, keywords: "env variables environments" },
    ],
  },
  {
    id: "admin",
    label: "Admin",
    items: [
      {
        href: "/access",
        label: "Access",
        icon: UsersRound,
        keywords: "people members users invite deactivate access teams roles rbac permissions isolation sharing",
      },
      { href: "/settings", label: "Settings", icon: Settings, keywords: "sign-in oidc sso policies general auto mode self learning license installation" },
      { href: "/logs", label: "Audit log", icon: ScrollText, keywords: "logs audit activity history changes events", permission: "audit:read" },
    ],
  },
  // Always in view, not inside a group that can be folded away (#950 U8).
  {
    id: "help",
    label: null,
    items: [
      { href: "/documentation", label: "Documentation", icon: LifeBuoy, keywords: "docs handbook help guide manual" },
    ],
  },
];

export const NAV_ITEMS: NavItem[] = NAV_GROUPS.flatMap((group) => group.items);

/** What "Start work" needs: it starts an execution. */
export const START_WORK_PERMISSION = "executions:create";

/**
 * The navigation a set of permissions can use. Entries for pages the role cannot open at
 * all are left out, and a group left empty goes with them. Before the permissions are
 * known (`undefined`) those entries stay out, so they never appear and then vanish.
 */
export function navGroupsFor(permissions: readonly string[] | undefined): NavGroup[] {
  return NAV_GROUPS.map((group) => ({
    ...group,
    items: group.items.filter((item) => !item.permission || hasPermission(permissions, item.permission)),
  })).filter((group) => group.items.length > 0);
}

/**
 * The four destinations a phone user needs within thumb reach. The ones after the fourth
 * step in when a role cannot use an earlier one, so the bar always holds four.
 */
export const MOBILE_PRIMARY = ["/", "/executions", "/approvals", "/agents", "/changes", "/agent-teams"];

export function mobilePrimaryFor(permissions: readonly string[] | undefined): NavItem[] {
  const visible = navGroupsFor(permissions).flatMap((group) => group.items);
  // Until the permissions are known, only the usual four are candidates, so a tab does
  // not step in and then step out again.
  const candidates = permissions ? MOBILE_PRIMARY : MOBILE_PRIMARY.slice(0, 4);
  return candidates.flatMap((href) => visible.find((item) => item.href === href) ?? []).slice(0, 4);
}

export function isActivePath(pathname: string, href: string) {
  if (href === "/") return pathname === "/";
  return pathname === href || pathname.startsWith(`${href}/`);
}

/** The "Start work" composer. Exact match: "/workers" is a different page. */
export function isWorkPath(pathname: string) {
  return pathname === "/work" || pathname.startsWith("/work/");
}

export function currentNavItem(pathname: string): NavItem | undefined {
  if (isWorkPath(pathname)) return undefined;
  return NAV_ITEMS.filter((item) => isActivePath(pathname, item.href)).at(-1);
}

export function pageLabel(pathname: string): string {
  if (isWorkPath(pathname)) return "Start work";
  // Reached from the user menu, not the sidebar.
  if (pathname === "/account") return "Your account";
  return pageTitle(pathname, currentNavItem(pathname)?.label ?? "ORBIT");
}
