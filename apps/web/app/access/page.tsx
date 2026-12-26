"use client";

import { useMemo, useState } from "react";
import { UserPlus, Users } from "lucide-react";
import { errorMessage } from "@orbit/api-client";

import { AddPersonDialog } from "@/components/access/people/add-person-dialog";
import {
  personName,
  useCustomRoles,
  useMemberships,
  usePeoplePermissions,
  useSignInMode,
  useUsers,
  type Membership,
} from "@/components/access/people/data";
import { PeopleList } from "@/components/access/people/people-list";
import { usePersonActions } from "@/components/access/people/person-actions";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { EmptyState } from "@/components/ui/empty-state";
import { HEADER_PRIMARY } from "@/components/ui/page-header";
import { ListCount, ListSkeleton, ListToolbar, SearchField } from "@/components/ui/resource-list";
import { Segmented } from "@/components/ui/segmented";
import { canActOn, hasPermission } from "@/lib/access";
import { useAccessTeams, useLicense } from "@/lib/queries";
import { whoCan } from "@/lib/role-can";
import { cn } from "@/lib/utils";

type StatusFilter = "active" | "deactivated" | "all";

/** Seats in use against the license limit, next to the list that spends them (F26). */
function SeatUsage() {
  const license = useLicense();
  // Usage is only returned to Owners and Admins; other roles see no seat line.
  if (!license.data?.usage) return null;
  const used = license.data.usage.seats;
  const limit = license.data.license.limits.seats;
  if (typeof limit !== "number") {
    return (
      <p className="tabular text-[13px] text-muted-foreground">
        {used} {used === 1 ? "seat" : "seats"} in use. Deactivated people do not hold a seat.
      </p>
    );
  }
  if (used >= limit) {
    return (
      <Callout tone="warning" title={`All ${limit} seats are in use`}>
        Adding or reactivating someone fails until you deactivate a person or extend the license.
      </Callout>
    );
  }
  return (
    <p className="tabular text-[13px] text-muted-foreground">
      {used} of {limit} seats in use. Deactivated people do not hold a seat.
    </p>
  );
}

export default function PeoplePage() {
  const permissions = usePeoplePermissions();
  const { canManage, canView, myId, myRole } = permissions;
  const users = useUsers();
  const memberships = useMemberships(canView);
  const teams = useAccessTeams(canView);
  const signInMode = useSignInMode();
  const actions = usePersonActions();
  const customRoles = useCustomRoles(canManage && hasPermission(permissions.permissions, "settings:read")).data ?? [];
  const [query, setQuery] = useState("");
  const [status, setStatus] = useState<StatusFilter>("active");
  const [adding, setAdding] = useState(false);

  const membershipsByUser = useMemo(() => {
    const map = new Map<string, Membership[]>();
    for (const membership of memberships.data ?? []) {
      const list = map.get(membership.userId) ?? [];
      list.push(membership);
      map.set(membership.userId, list);
    }
    return map;
  }, [memberships.data]);
  const teamsById = useMemo(() => new Map((teams.data ?? []).map((team) => [team.id, team])), [teams.data]);

  const all = users.data ?? [];
  const deactivatedCount = all.filter((person) => person.status !== "active").length;
  // With nobody deactivated the filter is noise; everyone is shown.
  const effectiveStatus: StatusFilter = deactivatedCount === 0 ? "all" : status;
  const needle = query.trim().toLowerCase();
  const shown = all
    .filter((person) =>
      effectiveStatus === "all"
        ? true
        : effectiveStatus === "active"
          ? person.status === "active"
          : person.status !== "active",
    )
    .filter(
      (person) =>
        !needle ||
        person.displayName.toLowerCase().includes(needle) ||
        person.email.toLowerCase().includes(needle),
    )
    .sort((a, b) => {
      // You first, then by name.
      if (a.id === myId) return -1;
      if (b.id === myId) return 1;
      return personName(a).localeCompare(personName(b));
    });
  const inFilter = all.filter((person) =>
    effectiveStatus === "all" ? true : effectiveStatus === "active" ? person.status === "active" : person.status !== "active",
  ).length;

  if (!permissions.loading && !canView) {
    return (
      <Callout tone="neutral" title="You cannot see people">
        Your role cannot see who is in this organization. Ask {whoCan("members:write")} for a role
        that can.
      </Callout>
    );
  }

  return (
    <div className="space-y-4">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
        <div className="min-w-0 flex-1 space-y-1">
          <SeatUsage />
          {!canManage && !permissions.loading ? (
            <p className="text-[13px] text-muted-foreground">
              You can see who is here. To add people or change roles, ask {whoCan("members:write")}.
            </p>
          ) : null}
        </div>
        {canManage ? (
          <Button onClick={() => setAdding(true)} className={cn("shrink-0", HEADER_PRIMARY)}>
            <UserPlus /> Add person
          </Button>
        ) : null}
      </div>

      <ListToolbar>
        <SearchField value={query} onChange={setQuery} placeholder="Search by name or email" label="Search people" />
        {deactivatedCount > 0 ? (
          <Segmented<StatusFilter>
            value={status}
            onChange={setStatus}
            label="Show people"
            options={[
              { value: "active", label: "Active", count: all.length - deactivatedCount },
              { value: "deactivated", label: "Deactivated", count: deactivatedCount },
              { value: "all", label: "All", count: all.length },
            ]}
          />
        ) : null}
      </ListToolbar>

      <StaleNotice what="This list" query={users} />
      {users.isLoading ? (
        <ListSkeleton rows={4} />
      ) : users.isLoadingError ? (
        <LoadError title="People could not be loaded" query={users} />
      ) : shown.length === 0 ? (
        needle || inFilter === 0 ? (
          <EmptyState
            icon={<Users />}
            title={needle ? "No one matches" : "No one here"}
            description={
              needle
                ? `Nobody's name or email contains "${query.trim()}".`
                : "No people match this filter."
            }
            action={
              <Button variant="outline" onClick={() => (needle ? setQuery("") : setStatus("all"))}>
                {needle ? "Clear search" : "Show everyone"}
              </Button>
            }
          />
        ) : null
      ) : (
        <>
          {memberships.isError || teams.isError ? (
            <Callout tone="neutral" title="Access teams are not shown">
              {errorMessage(memberships.error ?? teams.error)}
            </Callout>
          ) : null}
          <PeopleList
            people={shown}
            membershipsByUser={membershipsByUser}
            teamsById={teamsById}
            myId={myId}
            canAct={(person) => canActOn(person, { myRole, permissions: permissions.permissions, customRoles })}
            signInMode={signInMode}
            actions={canManage ? actions : undefined}
          />
          <ListCount shown={shown.length} total={inFilter} singular="person" plural="people" />
        </>
      )}

      {actions.dialog}
      {canManage ? <AddPersonDialog open={adding} onOpenChange={setAdding} /> : null}
    </div>
  );
}
