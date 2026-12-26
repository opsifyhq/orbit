"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { components } from "@orbit/api-client";

import type { AccessTeam } from "@/lib/access-teams";
import { BUILTIN_ORG_ROLES, hasPermission } from "@/lib/access";
import { api } from "@/lib/api";
import { request, requestAll } from "@/lib/http";
import { unwrap, useLicense, useMe, useMeta } from "@/lib/queries";

export type Person = components["schemas"]["User"];
export type Membership = components["schemas"]["TeamMember"];
export type CustomRole = components["schemas"]["CustomRole"];
export type { AccessTeam };

/** Query keys shared with the Access teams pages, so a change on one page refreshes the other. */
export const PEOPLE_KEYS = {
  users: ["users"] as const,
  memberships: ["team-memberships"] as const,
  roles: ["custom-roles"] as const,
  license: ["license"] as const,
};

export function useUsers() {
  return useQuery({
    queryKey: PEOPLE_KEYS.users,
    queryFn: () => requestAll<Person>("/api/v1/users"),
  });
}

export function useMemberships(enabled = true) {
  return useQuery({
    queryKey: PEOPLE_KEYS.memberships,
    queryFn: async () => unwrap(await api.GET("/api/v1/team-memberships")),
    enabled,
  });
}

export function useCustomRoles(enabled = true) {
  return useQuery({
    queryKey: PEOPLE_KEYS.roles,
    queryFn: async () => (await request<{ items: CustomRole[] }>("/api/v1/roles?limit=500")).items,
    enabled,
  });
}

/** Whether the install signs people in with OIDC, so "Not signed in yet" means something. */
export function useSignInMode(): string | undefined {
  const meta = useMeta();
  return (meta.data?.auth as { mode?: string } | undefined)?.mode;
}

export function notSignedInYet(person: Person, signInMode: string | undefined): boolean {
  return signInMode === "oidc" && person.status === "active" && !person.oidcSubject;
}

/** What the signed-in person may do on the People pages. */
export function usePeoplePermissions() {
  const me = useMe();
  const permissions = me.data?.permissions ?? [];
  const canManage = hasPermission(permissions, "members:write");
  return {
    loading: me.isLoading,
    me: me.data?.user,
    myId: me.data?.user.id,
    myRole: me.data?.user.role,
    permissions,
    canManage,
    canView: canManage || hasPermission(permissions, "members:read"),
    isOwner: me.data?.user.role === "owner",
  };
}

export function useTeamsLicensed(): { licensed: boolean; known: boolean } {
  const license = useLicense();
  // Until the license loads, do not claim a feature is missing.
  if (!license.isSuccess) return { licensed: true, known: false };
  return { licensed: license.data.license.features.includes("teams"), known: true };
}

export function isPrivilegedRole(role: string): boolean {
  return role === "owner" || role === "admin";
}

export function isBuiltinRole(role: string): boolean {
  return (BUILTIN_ORG_ROLES as readonly string[]).includes(role);
}

/** Change a person's organization role. */
export async function patchPersonRole(id: string, role: string): Promise<Person> {
  return unwrap(
    await api.PATCH("/api/v1/users/{user_id}", { params: { path: { user_id: id } }, body: { role } }),
  );
}

export function usePersonMutations() {
  const queryClient = useQueryClient();
  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: PEOPLE_KEYS.users });
    void queryClient.invalidateQueries({ queryKey: PEOPLE_KEYS.license });
  };
  const setRole = useMutation({
    mutationFn: ({ id, role }: { id: string; role: string }) => patchPersonRole(id, role),
    onSuccess: refresh,
  });
  const deactivate = useMutation({
    mutationFn: async (id: string) =>
      unwrap(
        await api.POST("/api/v1/users/{user_id}/deactivate", { params: { path: { user_id: id } } }),
      ),
    onSuccess: refresh,
  });
  const reactivate = useMutation({
    mutationFn: async (id: string) =>
      unwrap(
        await api.POST("/api/v1/users/{user_id}/reactivate", { params: { path: { user_id: id } } }),
      ),
    onSuccess: refresh,
  });
  return { setRole, deactivate, reactivate };
}

/** The API stores a deactivated person as `disabled`; people read it as "Deactivated". */
export function statusLabel(person: Pick<Person, "status">): string {
  return person.status === "active" ? "Active" : "Deactivated";
}

export function personName(person: Pick<Person, "displayName" | "email">): string {
  return person.displayName?.trim() || person.email;
}
