"use client";

import type { ReactNode } from "react";

import { Callout } from "@/components/ui/callout";
import { Skeleton } from "@/components/ui/skeleton";
import { hasPermission } from "@/lib/access";
import { useMe } from "@/lib/queries";
import { cannotSentence, ownerOnlySentence } from "@/lib/role-can";

/**
 * What the signed-in person's role allows, for hiding a control or explaining why it is
 * off (#950 U7). `allowed` is false while the role is still loading, so a button a role
 * cannot use never flashes in. The platform still checks every request.
 *
 * `canManage` is the item's own answer (`canManage` on an agent, skill or connection):
 * a role that may edit agents still cannot change somebody else's. Leave it out, or
 * undefined while the item loads, for actions that are not about one item.
 */
export function useCan(
  permission: string,
  canManage?: boolean,
): {
  allowed: boolean;
  /** The role allows it in general, but not on this item. For an agent or skill: propose the change instead. */
  notMine: boolean;
  loading: boolean;
  role: string | undefined;
  /** "Viewers cannot create agents. Ask an Owner, Admin or Operator." */
  reason: (action: string) => string;
} {
  const me = useMe();
  const role = me.data?.user.role;
  const permitted = hasPermission(me.data?.permissions, permission);
  return {
    allowed: permitted && canManage !== false,
    notMine: permitted && canManage === false,
    loading: me.isLoading,
    role,
    reason: (action) =>
      permitted && canManage === false ? ownerOnlySentence(action) : cannotSentence(role, permission, action),
  };
}

/**
 * A page or form only some roles can use. Others read one sentence that names their role
 * and the action, in place of a form they could fill in and not submit, or a load error.
 */
export function RoleGate({
  permission,
  canManage,
  action,
  children,
}: {
  permission: string;
  /** The item's own `canManage`, on a page that changes one item. */
  canManage?: boolean;
  /** What the page does, as it follows "cannot": "create agents". */
  action: string;
  children: ReactNode;
}) {
  const can = useCan(permission, canManage);
  if (can.loading) return <Skeleton className="h-64 rounded-xl" />;
  if (!can.allowed) {
    return (
      <Callout tone="neutral" title={canManage === false ? "Not yours to change" : "Not available for your role"}>
        {can.reason(action)}
      </Callout>
    );
  }
  return <>{children}</>;
}
