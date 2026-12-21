"use client";

import type { ReactNode } from "react";

import { Callout } from "@/components/ui/callout";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { useMe } from "@/lib/queries";
import { hasPermission } from "@/lib/access";
import { whoCan } from "@/lib/role-can";

/** A settings sub-page with its own URL: permission check, title and a way back. */
export function SettingsDetailPage({
  title,
  description,
  permission,
  back,
  children,
}: {
  title: string;
  description: string;
  permission: string;
  back?: { href: string; label: string };
  children: ReactNode;
}) {
  const me = useMe();
  if (me.isLoading) return <Skeleton className="h-64 rounded-xl" />;
  if (!hasPermission(me.data?.permissions, permission)) {
    return (
      <Callout tone="neutral" title="Nothing to show">
        Your role cannot view this page. Ask {whoCan(permission)} if you need access.
      </Callout>
    );
  }
  return (
    <div className="space-y-6">
      <PageHeader title={title} description={description} back={back} />
      {children}
    </div>
  );
}
