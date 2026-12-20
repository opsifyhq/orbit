"use client";

import { useState } from "react";
import Link from "next/link";
import { useMutation, useQueries, useQueryClient } from "@tanstack/react-query";
import { UserMinus, Users } from "lucide-react";
import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { EmptyState } from "@/components/ui/empty-state";
import { Field } from "@/components/ui/field";
import { Section } from "@/components/ui/section";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import {
  ACCESS_ROUTES,
  DEFAULT_TEAM_ROLE,
  TEAM_ROLES,
  teamRoleLabel,
  visibilityLabel,
} from "@/lib/access";
import { addTeamMember, listTeamResources, removeTeamMember, type TeamResourceItem } from "@/lib/access-teams";

import { PEOPLE_KEYS, isDefaultTeam, personName, type AccessTeam, type Membership, type Person } from "./data";

/** A person's access teams with their team role; managers change the role or remove them. */
export function PersonTeams({
  person,
  memberships,
  teams,
  loading,
  error,
  canManage,
  licensed,
}: {
  person: Person;
  memberships: Membership[];
  teams: AccessTeam[];
  loading: boolean;
  error: unknown;
  canManage: boolean;
  licensed: boolean;
}) {
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const [teamId, setTeamId] = useState("");
  const [role, setRole] = useState<string>(DEFAULT_TEAM_ROLE);
  const name = personName(person);
  const teamsById = new Map(teams.map((team) => [team.id, team]));
  const editable = canManage && licensed;

  const refresh = (changedTeamId: string) => {
    void queryClient.invalidateQueries({ queryKey: PEOPLE_KEYS.memberships });
    void queryClient.invalidateQueries({ queryKey: ["access-team-members", changedTeamId] });
    void queryClient.invalidateQueries({ queryKey: ["team-resources", changedTeamId] });
  };
  const upsert = useMutation({
    mutationFn: (input: { teamId: string; role: string }) =>
      addTeamMember(input.teamId, { userId: person.id, role: input.role }),
    onSuccess: (_, input) => refresh(input.teamId),
  });
  const remove = useMutation({
    mutationFn: (input: { teamId: string }) => removeTeamMember(input.teamId, person.id),
    onSuccess: (_, input) => refresh(input.teamId),
  });

  function changeTeamRole(membership: Membership, next: string) {
    const team = teamsById.get(membership.teamId)?.name ?? "this access team";
    const previous = membership.role;
    upsert.mutate(
      { teamId: membership.teamId, role: next },
      {
        onSuccess: () =>
          toast.success(`${name} is now ${teamRoleLabel(next)} in ${team}`, {
            // Long enough to read the toast and reach Undo.
            duration: 8000,
            action: {
              label: "Undo",
              onClick: () =>
                upsert.mutate(
                  { teamId: membership.teamId, role: previous },
                  { onError: (err) => toast.error(errorMessage(err)) },
                ),
            },
          }),
        onError: (err) => toast.error(errorMessage(err)),
      },
    );
  }

  async function leave(membership: Membership) {
    const team = teamsById.get(membership.teamId)?.name ?? "this access team";
    const ok = await confirm({
      title: `Remove ${name} from ${team}?`,
      description: `They lose access to resources that ${team} owns or that are shared with it, unless their role or another access team still grants it.`,
      confirmLabel: "Remove from access team",
      destructive: true,
    });
    if (!ok) return;
    remove.mutate(
      { teamId: membership.teamId },
      {
        onSuccess: () => toast.success(`${name} removed from ${team}`),
        onError: (err) => toast.error(errorMessage(err)),
      },
    );
  }

  const memberOf = new Set(memberships.map((membership) => membership.teamId));
  const joinable = teams.filter((team) => !memberOf.has(team.id) && !isDefaultTeam(team));
  const sorted = [...memberships].sort((a, b) =>
    (teamsById.get(a.teamId)?.name ?? "").localeCompare(teamsById.get(b.teamId)?.name ?? ""),
  );

  return (
    <Section
      title="Access teams"
      count={loading ? undefined : memberships.length}
      description="Access teams own resources and share them with their members. The team role decides what this person may do with them."
    >
      {canManage && !licensed ? (
        <Callout tone="neutral" title="Changing access teams needs a license">
          Existing memberships still apply. Adding people to access teams or changing their team role
          needs the teams feature.
        </Callout>
      ) : null}
      {loading ? (
        <Card className="p-4">
          <Skeleton className="h-16" />
        </Card>
      ) : error ? (
        <Callout tone="danger" title="Could not load access teams">
          {errorMessage(error)}
        </Callout>
      ) : sorted.length === 0 ? (
        <EmptyState icon={<Users />} title="In no access teams" description="They see only what their organization role and resource visibility allow." />
      ) : (
        <Card className="overflow-hidden [container-type:inline-size]">
          <ul className="divide-y">
            {sorted.map((membership) => {
              const team = teamsById.get(membership.teamId);
              const teamName = team?.name ?? "Access team";
              const isDefault = team ? isDefaultTeam(team) : false;
              const busy =
                (upsert.isPending && upsert.variables?.teamId === membership.teamId) ||
                (remove.isPending && remove.variables?.teamId === membership.teamId);
              return (
                <li
                  key={membership.teamId}
                  className="flex flex-col gap-2 px-4 py-3 [@container(min-width:30rem)]:flex-row [@container(min-width:30rem)]:items-center [@container(min-width:30rem)]:justify-between [@container(min-width:30rem)]:px-5"
                >
                  <div className="min-w-0">
                    <Link
                      href={ACCESS_ROUTES.team(membership.teamId)}
                      className="truncate text-sm font-medium hover:underline"
                    >
                      {teamName}
                    </Link>
                    {isDefault ? (
                      <p className="text-[13px] text-muted-foreground">Everyone in the organization is in it.</p>
                    ) : null}
                  </div>
                  <div className="flex items-center gap-2">
                    {editable ? (
                      <Select
                        aria-label={`Team role in ${teamName}`}
                        className="h-8 w-full text-[13px] [@container(min-width:30rem)]:w-36"
                        value={membership.role}
                        disabled={busy}
                        onChange={(event) => changeTeamRole(membership, event.target.value)}
                      >
                        {TEAM_ROLES.map((option) => (
                          <option key={option.value} value={option.value}>
                            {option.label}
                          </option>
                        ))}
                      </Select>
                    ) : (
                      <Badge variant="outline">{teamRoleLabel(membership.role)}</Badge>
                    )}
                    {editable && !isDefault ? (
                      <Button
                        size="icon-sm"
                        variant="ghost"
                        className="shrink-0 text-muted-foreground hover:text-destructive"
                        aria-label={`Remove from ${teamName}`}
                        disabled={busy}
                        onClick={() => void leave(membership)}
                      >
                        <UserMinus />
                      </Button>
                    ) : editable ? (
                      // Keeps the selects aligned with the rows that have a remove button.
                      <span className="hidden w-8 shrink-0 [@container(min-width:30rem)]:block" aria-hidden />
                    ) : null}
                  </div>
                </li>
              );
            })}
          </ul>
        </Card>
      )}

      {editable && !loading && !error ? (
        joinable.length ? (
          <Card className="p-4 [container-type:inline-size]">
            <div className="grid gap-3 [@container(min-width:30rem)]:grid-cols-[minmax(0,1fr)_10rem_auto] [@container(min-width:30rem)]:items-end">
              <Field label="Add to access team" htmlFor="person-add-team">
                <Select id="person-add-team" value={teamId} onChange={(event) => setTeamId(event.target.value)}>
                  <option value="">Choose an access team</option>
                  {joinable.map((team) => (
                    <option key={team.id} value={team.id}>
                      {team.name}
                    </option>
                  ))}
                </Select>
              </Field>
              <Field label="Team role" htmlFor="person-add-team-role">
                <Select id="person-add-team-role" value={role} onChange={(event) => setRole(event.target.value)}>
                  {TEAM_ROLES.map((option) => (
                    <option key={option.value} value={option.value}>
                      {option.label}
                    </option>
                  ))}
                </Select>
              </Field>
              <Button
                variant="outline"
                disabled={!teamId}
                loading={upsert.isPending && upsert.variables?.teamId === teamId}
                onClick={() =>
                  upsert.mutate(
                    { teamId, role },
                    {
                      onSuccess: () => {
                        toast.success(`${name} added to ${teamsById.get(teamId)?.name ?? "the access team"}`);
                        setTeamId("");
                      },
                      onError: (err) => toast.error(errorMessage(err)),
                    },
                  )
                }
              >
                Add
              </Button>
            </div>
          </Card>
        ) : (
          <p className="text-[13px] text-muted-foreground">
            {teams.some((team) => !isDefaultTeam(team))
              ? "They are in every access team."
              : "No other access teams exist yet."}
          </p>
        )
      ) : null}
    </Section>
  );
}

const RESOURCE_TYPES = [
  "agents",
  "agent_teams",
  "skills",
  "connections",
  "providers",
  "worker_profiles",
  "env_mappings",
  "triggers",
  "tool_policies",
] as const;

const RESOURCE_LABELS: Record<string, string> = {
  agents: "Agents",
  skills: "Skills",
  connections: "Connections",
  providers: "Model providers",
  worker_profiles: "Worker setups",
  agent_teams: "Agent teams",
  triggers: "Triggers",
  tool_policies: "Tool policies",
  env_mappings: "Worker variables",
};

/** The page that shows a resource, or null when it has none of its own. */
function resourceHref(item: TeamResourceItem): string | null {
  switch (item.resourceType) {
    case "agents":
      return `/agents/${item.id}`;
    case "skills":
      return `/skills/${item.id}`;
    case "connections":
      return `/connections/${item.id}`;
    case "agent_teams":
      return `/agent-teams/${item.id}`;
    case "providers":
      return `/models/${item.id}`;
    case "env_mappings":
      return `/environments/${item.id}`;
    case "worker_profiles":
      return "/workers";
    default:
      return null;
  }
}

const visibilityVariant = (value: string) => (value === "org" ? "warning" : value === "team" ? "info" : "outline");

const PREVIEW_LIMIT = 50;

/**
 * Resources owned by or shared with each of the person's access teams. This is what the
 * teams bring, not a computed answer to "what can they reach": role and visibility decide
 * the rest, which the note under the heading says.
 */
export function PersonTeamResources({ memberships, teams }: { memberships: Membership[]; teams: AccessTeam[] }) {
  const teamsById = new Map(teams.map((team) => [team.id, team]));
  const sorted = [...memberships].sort((a, b) =>
    (teamsById.get(a.teamId)?.name ?? "").localeCompare(teamsById.get(b.teamId)?.name ?? ""),
  );
  const results = useQueries({
    queries: sorted.map((membership) => ({
      queryKey: ["team-resources", membership.teamId, "person-preview"],
      queryFn: () => listTeamResources(membership.teamId, { limit: PREVIEW_LIMIT }),
    })),
  });

  return (
    <Section
      title="Resources through access teams"
      description={
        <>
          Resources owned by or shared with their access teams, and how widely each is visible. Their
          organization role still decides what they may do. Owners and admins see everything;{" "}
          <Link href={ACCESS_ROUTES.policy} className="font-medium text-foreground underline-offset-2 hover:underline">
            strict team isolation
          </Link>{" "}
          limits organization-visible resources to their owning team.
        </>
      }
    >
      {sorted.length === 0 ? (
        <p className="text-[13px] text-muted-foreground">No access teams, so nothing comes through them.</p>
      ) : (
        <div className="space-y-5">
          {sorted.map((membership, index) => {
            const result = results[index];
            const team = teamsById.get(membership.teamId);
            const teamName = team?.name ?? "Access team";
            const page = result?.data;
            const groups = new Map<string, TeamResourceItem[]>();
            for (const item of page?.items ?? []) {
              const list = groups.get(item.resourceType) ?? [];
              list.push(item);
              groups.set(item.resourceType, list);
            }
            const orderedGroups = [...groups.entries()].sort(
              ([a], [b]) =>
                RESOURCE_TYPES.indexOf(a as (typeof RESOURCE_TYPES)[number]) -
                RESOURCE_TYPES.indexOf(b as (typeof RESOURCE_TYPES)[number]),
            );
            return (
              <div key={membership.teamId} className="space-y-2">
                <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
                  <h3 className="text-sm font-semibold">
                    {teamName}
                    <span className="ml-2 text-[13px] font-normal text-muted-foreground">
                      as {teamRoleLabel(membership.role)}
                    </span>
                  </h3>
                  {page ? (
                    <Link
                      href={ACCESS_ROUTES.team(membership.teamId, "resources")}
                      className="text-[13px] font-medium text-primary hover:underline"
                    >
                      {page.total > page.items.length ? `All ${page.total} in ${teamName}` : "Open access team"}
                    </Link>
                  ) : null}
                </div>
                {result?.isLoading ? (
                  <Card className="p-4">
                    <Skeleton className="h-16" />
                  </Card>
                ) : result?.isError ? (
                  <Callout tone="neutral">{errorMessage(result.error)}</Callout>
                ) : !page || page.items.length === 0 ? (
                  <p className="rounded-lg border border-dashed px-4 py-3 text-[13px] text-muted-foreground">
                    Nothing is owned by or shared with {teamName}.
                  </p>
                ) : (
                  <Card className="overflow-hidden">
                    {orderedGroups.map(([type, items]) => (
                      <div key={type} className="border-b last:border-b-0">
                        <p className="border-b bg-subtle px-4 py-1.5 text-xs font-medium text-muted-foreground sm:px-5">
                          {RESOURCE_LABELS[type] ?? type}
                          <span className="tabular ml-1.5 font-normal">{items.length}</span>
                        </p>
                        <ul className="divide-y">
                          {items.map((item) => {
                            const href = resourceHref(item);
                            return (
                              <li
                                key={`${item.resourceType}-${item.id}`}
                                className="flex items-center justify-between gap-3 px-4 py-2.5 sm:px-5"
                              >
                                <div className="min-w-0">
                                  {href ? (
                                    <Link
                                      href={href}
                                      className="block truncate text-sm font-medium hover:underline"
                                    >
                                      {item.name}
                                    </Link>
                                  ) : (
                                    <span className="block truncate text-sm font-medium">{item.name}</span>
                                  )}
                                  <p className="text-[13px] text-muted-foreground">
                                    {item.isOwnerTeam ? `Owned by ${teamName}` : `Shared with ${teamName}`}
                                  </p>
                                </div>
                                <Badge variant={visibilityVariant(item.visibility)} className="shrink-0">
                                  {visibilityLabel(item.visibility)}
                                </Badge>
                              </li>
                            );
                          })}
                        </ul>
                      </div>
                    ))}
                  </Card>
                )}
              </div>
            );
          })}
        </div>
      )}
    </Section>
  );
}
