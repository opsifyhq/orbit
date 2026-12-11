"use client";

import type { ReactNode } from "react";
import { usePathname } from "next/navigation";

import { LinkTabs } from "@/components/ui/link-tabs";
import { PageHeader } from "@/components/ui/page-header";
import { ACCESS_ROUTES } from "@/lib/access";

const TABS = [
  {
    href: ACCESS_ROUTES.people,
    label: "People",
    match: (path: string) => path === ACCESS_ROUTES.people || path.startsWith("/access/people/"),
  },
  {
    href: ACCESS_ROUTES.teams,
    label: "Access teams",
    match: (path: string) => path.startsWith(ACCESS_ROUTES.teams),
  },
  { href: ACCESS_ROUTES.roles, label: "Roles" },
  { href: ACCESS_ROUTES.policy, label: "Policy" },
];

/** Who can reach what: people, the access teams that own resources, roles, and the rules. */
export default function AccessLayout({ children }: { children: ReactNode }) {
  const pathname = usePathname() ?? "";
  // A single team or person has its own header with a way back; the section tabs are for
  // the four lists.
  const detail = /^\/access\/(teams|people)\/[^/]+/.test(pathname);
  if (detail) return <>{children}</>;
  return (
    <div className="space-y-6">
      <PageHeader
        title="Access"
        description="Who is in this organization, which access teams own which resources, and what each role may do."
      />
      <LinkTabs tabs={TABS} label="Access sections" />
      <div>{children}</div>
    </div>
  );
}
