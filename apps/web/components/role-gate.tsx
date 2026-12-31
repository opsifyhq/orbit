"use client";

import type { ReactNode } from "react";

import { Callout } from "@/components/ui/callout";
import { LoadError } from "@/components/ui/load-error";
import { Skeleton } from "@/components/ui/skeleton";
import { canReviewIncidents, hasPermission } from "@/lib/access";
import { useMe } from "@/lib/queries";
import { cannotSentence, ownerOnlySentence, type ItemNeed } from "@/lib/role-can";

/**
 * What the signed-in person's role allows, for hiding a control or explaining why it is
 * off (#950 U7). `allowed` is false while the role is still loading, so a button a role
 * cannot use never flashes in. The platform still checks every request.
 *
 * `mine` is the item's own answer: `canManage` on an agent, skill or connection, or
 * `canUse` for an action that only uses the item, with `need` set to "use". A role that may
 * edit agents still cannot change somebody else's. Leave it out, or undefined while the
 * item loads, for actions that are not about one item.
 */
export function useCan(
  permission: string,
  mine?: boolean,
  need: ItemNeed = "manage",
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
    allowed: permitted && mine !== false,
    notMine: permitted && mine === false,
    loading: me.isLoading,
    role,
    reason: (action) =>
      permitted && mine === false ? ownerOnlySentence(action, need) : cannotSentence(role, permission, action),
  };
}

/**
 * A page or form only some roles can use. Others read one sentence that names their role
 * and the action, in place of a form they could fill in and not submit, or a load error.
 */
export function RoleGate({
  permission,
  canManage: mine,
  need,
  action,
  children,
}: {
  permission: string;
  /** The item's own `canManage`, on a page that changes one item, or `canUse` with `need="use"`. */
  canManage?: boolean;
  need?: ItemNeed;
  /** What the page does, as it follows "cannot": "create agents". */
  action: string;
  children: ReactNode;
}) {
  const can = useCan(permission, mine, need);
  if (can.loading) return <Skeleton className="h-64 rounded-xl" />;
  if (!can.allowed) {
    return (
      <Callout tone="neutral" title={mine === false ? "Not yours to change" : "Not available for your role"}>
        {can.reason(action)}
      </Callout>
    );
  }
  return <>{children}</>;
}

/** Mount incident queries only after the current user can review evidence. */
export function IncidentReviewGate({ children }: { children: ReactNode }) {
  const me = useMe();
  if (me.isPending) return <Skeleton className="h-64 rounded-xl" />;
  if (me.isError) return <LoadError title="Could not check your access to incident reports" query={me} />;
  if (!canReviewIncidents(me.data.permissions, me.data.user.role)) {
    return (
      <Callout tone="neutral" title="Not available for your role">
        Only Owners and Admins with audit access can review incident reports.
      </Callout>
    );
  }
  return <>{children}</>;
}
