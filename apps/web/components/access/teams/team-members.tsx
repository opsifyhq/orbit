"use client";

import Link from "next/link";
import { useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { RefreshCw, UserMinus, Users } from "lucide-react";
import { toast } from "sonner";

import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { useConfirm } from "@/components/ui/confirm";
import { EmptyState } from "@/components/ui/empty-state";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Section } from "@/components/ui/section";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import {
  ACCESS_ROUTES,
  DEFAULT_TEAM_ROLE,
  TEAM_ROLES,
  teamRoleLabel,
} from "@/lib/access";
import {
  addTeamMember,
  listTeamMembers,
  removeTeamMember,
  type AccessTeam,
} from "@/lib/access-teams";
import { errorMessage } from "@orbit/api-client";

import { useUsers } from "@/components/access/people/data";

import { LicenceNote } from "./licence-note";

type IdpGroup = { group: string; role: string | null };

/** Members of one access team: change a role in place, remove, or add several at once. */
export function TeamMembers({
  team,
  teamId,
  canManage,
  licensed,
  idpGroups,
}: {
  team: AccessTeam | undefined;
  teamId: string;
  /** From the team summary; undefined while it loads. */
  canManage: boolean | undefined;
  licensed: boolean;
  idpGroups: IdpGroup[];
}) {
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const users = useUsers();
  const members = useQuery({
    queryKey: ["access-team-members", teamId],
    queryFn: () => listTeamMembers(teamId),
    enabled: Boolean(teamId),
  });
  const teamName = team?.name ?? "this access team";
  const editable = Boolean(canManage) && licensed;

  const invalidate = () => {
    void queryClient.invalidateQueries({ queryKey: ["access-team-members", teamId] });
    void queryClient.invalidateQueries({ queryKey: ["team-resources", teamId] });
    void queryClient.invalidateQueries({ queryKey: ["team-memberships"] });
  };

  const changeRole = useMutation({
    mutationFn: (input: { userId: string; role: string }) => addTeamMember(teamId, input),
    onSuccess: (_, input) => {
      toast.success(`${userName(input.userId)} is now ${teamRoleLabel(input.role)}`);
      invalidate();
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  const removeMember = useMutation({
    mutationFn: (userId: string) => removeTeamMember(teamId, userId),
    onSuccess: () => {
      toast.success("Member removed");
      invalidate();
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  const userById = useMemo(
    () => new Map((users.data ?? []).map((user) => [user.id, user])),
    [users.data],
  );
  function userName(id: string) {
    const user = userById.get(id);
    return user?.displayName || user?.email || "Unknown person";
  }

  async function dropMember(id: string) {
    const ok = await confirm({
      title: `Remove ${userName(id)} from ${teamName}?`,
      description:
        "They lose access to resources this access team owns, unless another access team or their organization role grants it. You can add them again later.",
      confirmLabel: "Remove member",
      destructive: true,
    });
    if (ok) removeMember.mutate(id);
  }

  const memberIds = new Set((members.data ?? []).map((member) => member.userId));
  const addable = (users.data ?? []).filter(
    (user) => !memberIds.has(user.id) && user.status !== "disabled",
  );

  return (
    <div className="space-y-6">
      {idpGroups.length ? (
        <Callout tone="info" icon={<RefreshCw />} title={syncTitle(idpGroups)}>
          Sign-in adds people in {idpGroups.length === 1 ? "that group" : "those groups"} to this
          access team{rolesNote(idpGroups)}. Changes you make here can be undone at their next
          sign-in.
        </Callout>
      ) : null}

      {canManage === false ? (
        <Callout tone="neutral" title="Read-only membership">
          Only this access team&apos;s managers and organization owners or admins can change who belongs
          to it.
        </Callout>
      ) : null}

      <Section title="Members" count={members.data?.length}>
        <StaleNotice what="This list" query={members} />
        {members.isLoading ? (
          <Card className="p-5">
            <Skeleton className="h-24" />
          </Card>
        ) : members.isLoadingError ? (
          <LoadError title="Members could not be loaded" query={members} />
        ) : members.data?.length ? (
          <Card className="overflow-hidden">
            <ul className="divide-y">
              {members.data.map((member) => {
                const user = userById.get(member.userId);
                const name = userName(member.userId);
                return (
                  <li
                    key={member.userId}
                    className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:justify-between sm:gap-4"
                  >
                    <div className="min-w-0">
                      <Link
                        href={ACCESS_ROUTES.person(member.userId)}
                        className="block truncate text-sm font-medium hover:underline"
                      >
                        {name}
                      </Link>
                      {user?.email && user.email !== name ? (
                        <p className="truncate text-[13px] text-muted-foreground">{user.email}</p>
                      ) : null}
                      {idpGroups.length && user?.oidcSubject ? (
                        <p className="text-[13px] text-muted-foreground">
                          Signs in with SSO; their next sign-in may change this membership.
                        </p>
                      ) : null}
                    </div>
                    <div className="flex items-center gap-2">
                      {editable ? (
                        <Select
                          aria-label={`Team role for ${name}`}
                          className="w-full sm:w-40"
                          value={member.role}
                          disabled={changeRole.isPending && changeRole.variables?.userId === member.userId}
                          onChange={(event) =>
                            changeRole.mutate({ userId: member.userId, role: event.target.value })
                          }
                        >
                          {TEAM_ROLES.map((option) => (
                            <option key={option.value} value={option.value}>
                              {option.label}
                            </option>
                          ))}
                        </Select>
                      ) : (
                        <span className="text-sm">{teamRoleLabel(member.role)}</span>
                      )}
                      {editable ? (
                        <Button
                          size="icon"
                          variant="ghost"
                          className="shrink-0 text-muted-foreground hover:text-destructive"
                          aria-label={`Remove ${name} from ${teamName}`}
                          onClick={() => void dropMember(member.userId)}
                        >
                          <UserMinus />
                        </Button>
                      ) : null}
                    </div>
                  </li>
                );
              })}
            </ul>
          </Card>
        ) : (
          <EmptyState
            icon={<Users />}
            title="No members yet"
            description="Add people below. Members see and use what this access team owns, according to their team role."
          />
        )}
        {canManage && !licensed ? (
          <LicenceNote>
            Changing membership needs a license with the access teams feature. Existing members keep
            their access.
          </LicenceNote>
        ) : null}
      </Section>

      {editable ? (
        <AddMembers
          teamId={teamId}
          teamName={teamName}
          candidates={addable}
          people={users}
          onAdded={invalidate}
        />
      ) : null}

      <Section title="Roles in this access team" description="A team role applies only to what this access team owns.">
        <dl className="grid gap-3 sm:grid-cols-3">
          {TEAM_ROLES.map((option) => (
            <div key={option.value}>
              <dt className="text-sm font-medium">{option.label}</dt>
              <dd className="mt-0.5 text-[13px] text-muted-foreground">{option.hint}</dd>
            </div>
          ))}
        </dl>
      </Section>
    </div>
  );
}

function syncTitle(groups: IdpGroup[]) {
  const names = groups.map((entry) => entry.group);
  return names.length === 1
    ? `Synced from IdP group ${names[0]}`
    : `Synced from IdP groups ${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
}

function rolesNote(groups: IdpGroup[]) {
  const roles = [...new Set(groups.map((entry) => entry.role).filter(Boolean))] as string[];
  if (!roles.length) return "";
  return ` as ${roles.map(teamRoleLabel).join(" or ")}`;
}

type Candidate = { id: string; displayName: string; email: string };

/** Pick several people, give them one team role, add them in one go. */
function AddMembers({
  teamId,
  teamName,
  candidates,
  people,
  onAdded,
}: {
  teamId: string;
  teamName: string;
  candidates: Candidate[];
  /** The request the candidates come from. */
  people: ReturnType<typeof useUsers>;
  onAdded: () => void;
}) {
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [role, setRole] = useState<string>(DEFAULT_TEAM_ROLE);

  const needle = query.trim().toLowerCase();
  const visible = needle
    ? candidates.filter(
        (user) =>
          user.displayName.toLowerCase().includes(needle) || user.email.toLowerCase().includes(needle),
      )
    : candidates;
  // A selection hidden by the search is not added (selection acts on what is on screen).
  const chosen = visible.filter((user) => selected.has(user.id));

  const add = useMutation({
    mutationFn: async () => {
      const failed: string[] = [];
      for (const user of chosen) {
        try {
          await addTeamMember(teamId, { userId: user.id, role });
        } catch (error) {
          failed.push(`${user.displayName || user.email}: ${errorMessage(error)}`);
        }
      }
      return { added: chosen.length - failed.length, failed };
    },
    onSuccess: ({ added, failed }) => {
      if (failed.length) {
        toast.warning(`${added} added, ${failed.length} failed`, { description: failed[0] });
      } else {
        toast.success(`${added} ${added === 1 ? "person" : "people"} added to ${teamName}`);
      }
      setSelected(new Set());
      setQuery("");
      onAdded();
    },
  });

  function toggle(id: string) {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  return (
    <Section title="Add people">
      <Card className="space-y-3 p-4">
        {people.isLoading ? (
          <Skeleton className="h-24" />
        ) : people.isLoadingError ? (
          <LoadError title="People could not be loaded" query={people} />
        ) : candidates.length === 0 ? (
          <p className="text-[13px] text-muted-foreground">
            Everyone in the organization is already in this access team. People appear here after
            they are added under{" "}
            <Link href={ACCESS_ROUTES.people} className="font-medium text-foreground underline underline-offset-2">
              People
            </Link>
            .
          </p>
        ) : (
          <>
            {candidates.length > 6 ? (
              <Input
                type="search"
                aria-label="Search people to add"
                placeholder="Search by name or email"
                value={query}
                onChange={(event) => setQuery(event.target.value)}
              />
            ) : null}
            <ul
              aria-label="People who can be added"
              className="max-h-72 divide-y overflow-y-auto rounded-lg border"
            >
              {visible.map((user) => (
                <li key={user.id}>
                  <label className="flex min-h-11 cursor-pointer items-center gap-3 px-3 py-2 hover:bg-muted/50">
                    <Checkbox
                      checked={selected.has(user.id)}
                      onChange={() => toggle(user.id)}
                    />
                    <span className="min-w-0">
                      <span className="block truncate text-sm">{user.displayName || user.email}</span>
                      {user.displayName && user.displayName !== user.email ? (
                        <span className="block truncate text-[13px] text-muted-foreground">{user.email}</span>
                      ) : null}
                    </span>
                  </label>
                </li>
              ))}
              {visible.length === 0 ? (
                <li className="px-3 py-3 text-[13px] text-muted-foreground">No one matches “{query}”.</li>
              ) : null}
            </ul>
            <div className="flex flex-col gap-3 sm:flex-row sm:items-end">
              <Field label="Team role" htmlFor="add-members-role" className="sm:w-48">
                <Select id="add-members-role" value={role} onChange={(event) => setRole(event.target.value)}>
                  {TEAM_ROLES.map((option) => (
                    <option key={option.value} value={option.value}>
                      {option.label}
                    </option>
                  ))}
                </Select>
              </Field>
              <Button
                className="sm:mb-px"
                disabled={chosen.length === 0}
                loading={add.isPending}
                onClick={() => add.mutate()}
              >
                {chosen.length > 1 ? `Add ${chosen.length} people` : "Add person"}
              </Button>
              {chosen.length === 0 ? (
                <span className="text-[13px] text-muted-foreground sm:mb-2.5">Tick the people to add.</span>
              ) : null}
            </div>
          </>
        )}
      </Card>
    </Section>
  );
}
