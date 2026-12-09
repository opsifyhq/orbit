"use client";

import { useQuery } from "@tanstack/react-query";
import { Building2, Lock, Users, type LucideIcon } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { listAccessTeams } from "@/lib/access-teams";

// Who can see it is not a health signal, so no green: the icon and word carry it.
const VISIBILITY: Record<string, { label: string; variant: "secondary" | "info"; icon: LucideIcon }> = {
  private: { label: "Private", variant: "secondary", icon: Lock },
  team: { label: "Team", variant: "info", icon: Users },
  org: { label: "Organization", variant: "secondary", icon: Building2 },
};

/**
 * The owning team and visibility of a resource. Team names are resolved from the access
 * teams the caller may see; an owner the caller cannot see stays explicitly unnamed.
 */
export function ResourceAccess({
  ownerTeamId,
  visibility,
  inline,
  className,
}: {
  ownerTeamId?: string | null;
  visibility?: string | null;
  /** One neutral badge, for a row of badges, instead of the stacked list-column form. */
  inline?: boolean;
  className?: string;
}) {
  const teams = useQuery({ queryKey: ["access-teams"], queryFn: listAccessTeams, staleTime: 60_000 });
  const name = ownerTeamId
    ? teams.data?.find((team) => team.id === ownerTeamId)?.name ??
      (teams.isLoading ? "Loading team…" : "Team not visible")
    : visibility === "org"
      ? "Organization"
      : "Personal";
  const scope = VISIBILITY[visibility ?? ""] ?? {
    label: visibility ? visibility[0].toUpperCase() + visibility.slice(1) : "Unknown",
    variant: "secondary" as const,
    icon: null,
  };
  if (inline) {
    return (
      <Badge variant="secondary" className={className} title="Owner and who can see it">
        {name === scope.label ? name : `${name} · ${scope.label}`}
      </Badge>
    );
  }
  const Icon = scope.icon;
  return (
    <span className={className}>
      <span className="block truncate text-[13px] font-medium">{name}</span>
      <Badge variant={scope.variant} className="mt-1">
        {Icon ? <Icon className="h-3 w-3" aria-hidden /> : null}
        {scope.label}
      </Badge>
    </span>
  );
}
