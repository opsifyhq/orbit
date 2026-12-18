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
  Sparkles,
  ShieldCheck,
  Terminal,
  UsersRound,
  Workflow,
  type LucideIcon,
} from "lucide-react";

import { pageTitle } from "@/lib/page-title";

export interface NavItem {
  href: string;
  label: string;
  icon: LucideIcon;
  /** Extra words the command palette matches on. */
  keywords?: string;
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
      { href: "/approvals", label: "Approvals", icon: ShieldCheck, keywords: "review pending human" },
      { href: "/changes", label: "Changes", icon: GitPullRequestArrow, keywords: "proposals review restore rollback versions diff" },
    ],
  },
  {
    id: "build",
    label: "Build",
    items: [
      { href: "/agents", label: "Agents", icon: Bot, keywords: "definitions studio" },
      { href: "/agent-teams", label: "Agent teams", icon: Workflow, keywords: "pipeline orchestration" },
      { href: "/skills", label: "Skills", icon: BookOpen, keywords: "skill.md packages" },
      { href: "/composer", label: "Guided setup", icon: Sparkles, keywords: "composer ai draft guided create" },
    ],
  },
  {
    id: "connect",
    label: "Connect",
    items: [
      { href: "/connections", label: "Connections", icon: Cable, keywords: "connectors integrations github gitlab telegram webhook" },
      { href: "/models", label: "Model providers", icon: Boxes, keywords: "models llm openai gateway" },
      { href: "/outputs", label: "Outputs", icon: Megaphone, keywords: "notifications slack mattermost telegram webhook" },
    ],
  },
  {
    id: "infrastructure",
    label: "Infrastructure",
    items: [
      { href: "/workers", label: "Workers", icon: Server, keywords: "profiles launches docker kubernetes" },
      { href: "/harnesses", label: "Harnesses", icon: Cpu, keywords: "adapters opencode pi mock claude" },
      { href: "/environments", label: "Environments", icon: Terminal, keywords: "env variables environments" },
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
      { href: "/logs", label: "Logs", icon: ScrollText, keywords: "audit log activity history changes events" },
      { href: "/documentation", label: "Documentation", icon: LifeBuoy, keywords: "docs handbook help guide manual" },
    ],
  },
];

export const NAV_ITEMS: NavItem[] = NAV_GROUPS.flatMap((group) => group.items);

/** The four destinations a phone user needs within thumb reach. */
export const MOBILE_PRIMARY = ["/", "/executions", "/approvals", "/agents"];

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
