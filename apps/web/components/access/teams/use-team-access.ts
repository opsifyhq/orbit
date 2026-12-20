"use client";

import { useQuery } from "@tanstack/react-query";

import { DEFAULT_TEAM_SLUG, idpGroupsForTeam, hasPermission } from "@/lib/access";
import { request } from "@/lib/http";
import { useLicense, useMe } from "@/lib/queries";

/**
 * What the caller may change on access teams. Until the license is known controls stay
 * available (the API still enforces it), so a slow license call never greys out the page.
 */
export function useTeamAccess() {
  const license = useLicense();
  const me = useMe();
  const features = license.data?.license.features ?? [];
  const known = license.isSuccess;
  const permissions = me.data?.permissions ?? [];
  return {
    licenseKnown: known,
    /** Creating teams and changing membership. */
    teamsLicensed: !known || features.includes("teams"),
    /** Changing which team owns a resource, and its visibility. */
    ownershipLicensed: !known || (features.includes("teams") && features.includes("resource_permissions")),
    canWriteSettings: hasPermission(permissions, "settings:write"),
    userId: me.data?.user.id,
  };
}

type OidcTeamGroups = { teamGroups?: Record<string, string> | null };

/**
 * IdP groups that set this team's membership at sign-in. Reading the OIDC settings needs
 * settings:write; without it the mapping is unknown and nothing is shown.
 */
export function useIdpGroups(slug: string | undefined, enabled: boolean) {
  const oidc = useQuery({
    queryKey: ["settings", "oidc"],
    queryFn: () => request<OidcTeamGroups>("/api/v1/settings/oidc"),
    enabled,
    staleTime: 60_000,
    retry: false,
  });
  return slug ? idpGroupsForTeam(oidc.data?.teamGroups, slug) : [];
}

export const isDefaultTeam = (team: { slug: string } | undefined) => team?.slug === DEFAULT_TEAM_SLUG;
