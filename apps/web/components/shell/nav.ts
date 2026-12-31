import {
  Activity,
  BookOpen,
  Bot,
  Boxes,
  Cable,
  CalendarClock,
  CircleUser,
  Cpu,
  Gauge,
  GitPullRequestArrow,
  IdCard,
  KeyRound,
  LifeBuoy,
  Megaphone,
  Play,
  ScrollText,
  Server,
  Settings,
  ShieldCheck,
  Terminal,
  UsersRound,
  Workflow,
  type LucideIcon,
} from "lucide-react";

import { pageNameAt } from "@/lib/navigation";
import { pageTitle } from "@/lib/page-title";

/** The menu itself is in `lib/navigation.ts`; here are its icons. */
export const ENTRY_ICONS: Record<string, LucideIcon> = {
  overview: Gauge,
  executions: Activity,
  review: ShieldCheck,
  agents: Bot,
  connections: Cable,
  settings: Settings,
  help: LifeBuoy,
  work: Play,
};

/** Icons of single pages, for search. */
export const PAGE_ICONS: Record<string, LucideIcon> = {
  "/": Gauge,
  "/executions": Activity,
  "/agent-teams/runs": Activity,
  "/schedules": CalendarClock,
  "/account": CircleUser,
  "/account#tokens": KeyRound,
  "/approvals": ShieldCheck,
  "/changes": GitPullRequestArrow,
  "/work/kubernetes/incidents": ShieldCheck,
  "/agents": Bot,
  "/agent-teams": Workflow,
  "/skills": BookOpen,
  "/connections": Cable,
  "/models": Boxes,
  "/outputs": Megaphone,
  "/workers": Server,
  "/harnesses": Cpu,
  "/environments": Terminal,
  "/access": UsersRound,
  "/settings": Settings,
  "/settings/sign-in": KeyRound,
  "/settings/installation": IdCard,
  "/logs": ScrollText,
  "/documentation": LifeBuoy,
};

export function pageLabel(pathname: string): string {
  return pageTitle(pathname, pageNameAt(pathname) ?? "ORBIT");
}
