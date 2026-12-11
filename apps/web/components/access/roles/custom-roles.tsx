"use client";

import Link from "next/link";
import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus } from "lucide-react";
import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { EmptyState } from "@/components/ui/empty-state";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { ALL_PERMISSIONS, PERMISSION_GROUPS, hasPermission, permissionLabel } from "@/lib/access";
import { request } from "@/lib/http";
import { useLicense, useMe } from "@/lib/queries";

import { RoleDialog, customRolesQueryKey, type CustomRole } from "./role-dialog";

type UserRow = { id: string; role: string; status: string };

/** Each permission group a role touches, with the permissions it grants there. */
function grantedByGroup(permissions: readonly string[]) {
  const all = permissions.includes("*");
  return PERMISSION_GROUPS.map((group) => ({
    label: group.label,
    granted: (group.permissions as readonly string[]).filter((p) => all || permissions.includes(p)),
  })).filter((group) => group.granted.length > 0);
}

function peopleLabel(count: number) {
  return count === 1 ? "1 person" : `${count} people`;
}

/** Custom roles: named permission sets that replace a built-in role for the people who have one. */
export function CustomRoles() {
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const me = useMe();
  const license = useLicense();
  const roles = useQuery({
    queryKey: customRolesQueryKey,
    queryFn: async () => (await request<{ items: CustomRole[] }>("/api/v1/roles?limit=500")).items,
  });
  // Who has each role, for the counts and the delete warning. Optional: without
  // `members:read` the counts are left out rather than guessed.
  const users = useQuery({
    queryKey: ["users"],
    queryFn: async () => (await request<{ items: UserRow[] }>("/api/v1/users?limit=500")).items,
  });

  const [dialogOpen, setDialogOpen] = useState(false);
  const [editing, setEditing] = useState<CustomRole | null>(null);

  const remove = useMutation({
    mutationFn: (role: CustomRole) => request(`/api/v1/roles/${role.id}`, { method: "DELETE" }),
    onSuccess: (_, role) => {
      toast.success(`Role ${role.name} deleted`);
      void queryClient.invalidateQueries({ queryKey: customRolesQueryKey });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  const held = me.data?.permissions;
  const canManage = hasPermission(held, "settings:write");
  // Until the license is known, leave the actions available; the API still enforces it.
  const licensed = !license.isSuccess || license.data.license.features.includes("custom_roles");
  const assigned = (role: CustomRole) =>
    users.data ? users.data.filter((user) => user.role === role.name).length : undefined;

  /** Why this person cannot change a role, or null when they can. */
  function lockedReason(role: CustomRole): string | null {
    if (!licensed) return "Custom roles need a license that includes them.";
    if (me.data?.user.role === role.name) return "You cannot change the role you have yourself.";
    const beyond = (role.permissions.includes("*") ? ALL_PERMISSIONS : role.permissions).filter(
      (p) => !hasPermission(held, p),
    );
    if (held && beyond.length) return "This role grants permissions you do not hold.";
    return null;
  }

  function openCreate() {
    setEditing(null);
    setDialogOpen(true);
  }

  async function confirmDelete(role: CustomRole) {
    const count = assigned(role);
    const ok = await confirm({
      title: `Delete role ${role.name}?`,
      description:
        count === undefined
          ? "Anyone who has this role is locked out of ORBIT until someone gives them another role. This cannot be undone."
          : count === 0
            ? "Nobody has this role. Deleting it cannot be undone."
            : `${peopleLabel(count)} ${count === 1 ? "has" : "have"} this role and will be locked out of ORBIT until someone gives them another role. This cannot be undone.`,
      confirmLabel: "Delete role",
      destructive: true,
    });
    if (ok) remove.mutate(role);
  }

  const newRoleButton = (variant: "outline" | "default") =>
    canManage ? (
      <Button
        variant={variant}
        onClick={openCreate}
        disabled={!licensed}
        title={licensed ? undefined : "Custom roles need a license that includes them"}
      >
        <Plus /> New role
      </Button>
    ) : null;

  return (
    <Section
      title="Custom roles"
      count={roles.data?.length}
      description="Your own permission sets, for when no built-in role fits. A person has either a built-in role or a custom one."
      actions={roles.data?.length ? newRoleButton("outline") : undefined}
    >
      {license.isSuccess && !licensed ? (
        <Callout
          tone="neutral"
          title="Custom roles are not in this license"
          action={
            <Button asChild variant="outline" size="sm">
              <Link href="/documentation/guide/licensing">About licenses</Link>
            </Button>
          }
        >
          Install a license that includes custom roles to create them. Until then, give people one of the
          built-in roles.
        </Callout>
      ) : null}

      {roles.isLoading ? (
        <Card className="overflow-hidden" aria-busy="true">
          {[0, 1].map((index) => (
            <div key={index} className="space-y-2 border-b px-4 py-3.5 last:border-b-0 sm:px-5">
              <Skeleton className="h-4 w-40" />
              <Skeleton className="h-3.5 w-3/4" />
            </div>
          ))}
        </Card>
      ) : roles.isError ? (
        <Callout
          tone="danger"
          title="Could not load custom roles"
          action={
            <Button variant="outline" size="sm" loading={roles.isFetching} onClick={() => void roles.refetch()}>
              Try again
            </Button>
          }
        >
          {errorMessage(roles.error)}
        </Callout>
      ) : roles.data?.length ? (
        <Card className="overflow-hidden">
          <ul>
            {roles.data.map((role) => {
              const count = assigned(role);
              const reason = lockedReason(role);
              const total = role.permissions.includes("*") ? ALL_PERMISSIONS.length : role.permissions.length;
              return (
                <li
                  key={role.id}
                  className="flex flex-col gap-3 border-b px-4 py-3.5 last:border-b-0 sm:flex-row sm:items-start sm:justify-between sm:gap-6 sm:px-5"
                >
                  <div className="min-w-0 space-y-1.5">
                    <div className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5">
                      <p className="break-words text-sm font-semibold">{role.name}</p>
                      <p className="tabular text-xs text-muted-foreground">
                        {total} of {ALL_PERMISSIONS.length} permissions
                        {count !== undefined ? ` · ${peopleLabel(count)}` : ""}
                      </p>
                    </div>
                    <dl className="space-y-0.5 text-[13px]">
                      {grantedByGroup(role.permissions).map((group) => (
                        <div key={group.label}>
                          <dt className="inline font-medium text-foreground/80">{group.label}: </dt>
                          <dd className="inline text-muted-foreground">
                            {group.granted.map(permissionLabel).join(", ")}
                          </dd>
                        </div>
                      ))}
                    </dl>
                  </div>
                  {canManage ? (
                    <div className="flex shrink-0 gap-2">
                      <Button
                        size="sm"
                        variant="outline"
                        disabled={Boolean(reason)}
                        title={reason ?? undefined}
                        onClick={() => {
                          setEditing(role);
                          setDialogOpen(true);
                        }}
                      >
                        Edit
                      </Button>
                      <Button
                        size="sm"
                        variant="ghost"
                        className="text-destructive hover:text-destructive"
                        disabled={Boolean(reason)}
                        title={reason ?? undefined}
                        onClick={() => void confirmDelete(role)}
                      >
                        Delete
                      </Button>
                    </div>
                  ) : null}
                </li>
              );
            })}
          </ul>
        </Card>
      ) : licensed ? (
        <EmptyState
          title="No custom roles yet"
          description="Create one when no built-in role fits, for example a release manager who may start runs and decide approvals but not edit agents."
          action={newRoleButton("outline")}
        />
      ) : null}

      <RoleDialog
        open={dialogOpen}
        onOpenChange={setDialogOpen}
        role={editing}
        held={held}
        existingNames={(roles.data ?? []).map((role) => role.name)}
        assignedCount={editing ? assigned(editing) : 0}
      />
    </Section>
  );
}
