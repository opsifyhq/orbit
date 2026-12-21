"use client";

import type { ReactNode } from "react";

import { Callout } from "@/components/ui/callout";
import { Skeleton } from "@/components/ui/skeleton";
import { hasPermission } from "@/lib/access";
import { useMe } from "@/lib/queries";
import { cannotSentence } from "@/lib/role-can";

/**
 * What the signed-in person's role allows, for hiding a control or explaining why it is
 * off (#950 U7). `allowed` is false while the role is still loading, so a button a role
 * cannot use never flashes in. The platform still checks every request.
 */
export function useCan(permission: string): {
  allowed: boolean;
  loading: boolean;
  role: string | undefined;
  /** "Viewers cannot create agents. Ask an Owner, Admin or Operator." */
  reason: (action: string) => string;
} {
  const me = useMe();
  const role = me.data?.user.role;
  return {
    allowed: hasPermission(me.data?.permissions, permission),
    loading: me.isLoading,
    role,
    reason: (action) => cannotSentence(role, permission, action),
  };
}

/**
 * A page or form only some roles can use. Others read one sentence that names their role
 * and the action, in place of a form they could fill in and not submit, or a load error.
 */
export function RoleGate({
  permission,
  action,
  children,
}: {
  permission: string;
  /** What the page does, as it follows "cannot": "create agents". */
  action: string;
  children: ReactNode;
}) {
  const can = useCan(permission);
  if (can.loading) return <Skeleton className="h-64 rounded-xl" />;
  if (!can.allowed) {
    return (
      <Callout tone="neutral" title="Not available for your role">
        {can.reason(action)}
      </Callout>
    );
  }
  return <>{children}</>;
}
