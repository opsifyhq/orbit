"use client";

export const dynamic = "force-dynamic";

import { useParams } from "next/navigation";
import { MoreHorizontal, UserCheck, UserX } from "lucide-react";
import { errorMessage } from "@orbit/api-client";

import {
  isBuiltinRole,
  isPrivilegedRole,
  notSignedInYet,
  personName,
  statusLabel,
  useCustomRoles,
  useMemberships,
  usePeoplePermissions,
  useSignInMode,
  useTeamsLicensed,
  useUsers,
  type Person,
} from "@/components/access/people/data";
import { usePersonActions } from "@/components/access/people/person-actions";
import { PersonTeamResources, PersonTeams } from "@/components/access/people/person-teams";
import { LoadFailure } from "@/components/load-failure";
import { useResourceTitle } from "@/components/shell/use-resource-title";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { DescriptionList } from "@/components/ui/description-list";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { PageHeader } from "@/components/ui/page-header";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { ACCESS_ROUTES, canActOn, hasPermission, ORG_ROLE_HINTS, orgRoleLabel, permissionLabel } from "@/lib/access";
import { useAccessTeams } from "@/lib/queries";
import { formatDate, formatDateTime } from "@/lib/utils";

const BACK = { href: ACCESS_ROUTES.people, label: "People" };

/** What the organization role means: the built-in summary, or a custom role's permissions. */
function OrganizationRole({ role }: { role: string }) {
  const custom = useCustomRoles(!isBuiltinRole(role));
  const definition = custom.data?.find((item) => item.name === role);
  return (
    <Section title="Organization role">
      <Card className="space-y-2 p-4">
        <p className="text-sm font-semibold">{orgRoleLabel(role)}</p>
        {isBuiltinRole(role) ? (
          <p className="text-[13px] text-muted-foreground">{ORG_ROLE_HINTS[role]}</p>
        ) : custom.isLoading ? (
          <Skeleton className="h-16" />
        ) : definition ? (
          <>
            <p className="text-[13px] text-muted-foreground">
              Custom role with {definition.permissions.length} permission
              {definition.permissions.length === 1 ? "" : "s"}:
            </p>
            <ul className="space-y-1 text-[13px]">
              {definition.permissions.map((permission) => (
                <li key={permission}>{permissionLabel(permission)}</li>
              ))}
            </ul>
          </>
        ) : (
          <p className="text-[13px] text-muted-foreground">
            {custom.isError ? errorMessage(custom.error) : "This custom role no longer exists, so it grants nothing."}
          </p>
        )}
      </Card>
    </Section>
  );
}

function Facts({ person, signInMode }: { person: Person; signInMode?: string }) {
  return (
    <Section title="Details">
      <Card className="p-4">
        <DescriptionList
          items={[
            { label: "Email", value: <span className="break-all">{person.email}</span> },
            {
              label: "Status",
              value: statusLabel(person),
            },
            signInMode === "oidc" && {
              label: "Single sign-on",
              value: person.oidcSubject ? "Linked" : "Not signed in yet",
            },
            { label: "Added", value: <span title={formatDateTime(person.createdAt)}>{formatDate(person.createdAt)}</span> },
            {
              label: "Last changed",
              value: <span title={formatDateTime(person.updatedAt)}>{formatDate(person.updatedAt)}</span>,
            },
          ]}
        />
      </Card>
    </Section>
  );
}

export default function PersonPage() {
  const params = useParams<{ id: string }>();
  const id = params.id;
  const permissions = usePeoplePermissions();
  const { canManage, canView, myId, myRole } = permissions;
  const users = useUsers();
  const memberships = useMemberships(canView);
  const teams = useAccessTeams(canView);
  const signInMode = useSignInMode();
  const { licensed } = useTeamsLicensed();
  const actions = usePersonActions();
  const customRoles = useCustomRoles(canManage && hasPermission(permissions.permissions, "settings:read")).data ?? [];
  const person = users.data?.find((candidate) => candidate.id === id);
  useResourceTitle(person ? personName(person) : null, "People");

  if (!permissions.loading && !canView) {
    return <LoadFailure noun="person" status={403} back={BACK} />;
  }
  if (!users.data) {
    if (users.isError) {
      return <LoadFailure noun="person" error={users.error} back={BACK} onRetry={() => void users.refetch()} retrying={users.isFetching} />;
    }
    return (
      <div className="space-y-6" aria-busy="true">
        <PageHeader title="Person" back={BACK} />
        <Skeleton className="h-48 rounded-xl" />
      </div>
    );
  }
  if (!person) return <LoadFailure noun="person" status={404} back={BACK} />;

  const isSelf = person.id === myId;
  const allowed = canManage && canActOn(person, { myRole, permissions: permissions.permissions, customRoles });
  const active = person.status === "active";
  const personMemberships = (memberships.data ?? []).filter((membership) => membership.userId === person.id);
  // The platform lets Owners, Admins and the lead of a team change its members.
  const managedTeamIds = isPrivilegedRole(myRole ?? "")
    ? null
    : new Set(
        (memberships.data ?? [])
          .filter((membership) => membership.userId === myId && membership.role === "lead")
          .map((membership) => membership.teamId),
      );
  const name = personName(person);

  return (
    <div className="space-y-6">
      <PageHeader
        title={name}
        description={person.displayName && person.displayName !== person.email ? person.email : undefined}
        back={BACK}
        meta={
          <>
            <span className="text-[13px] font-medium">{orgRoleLabel(person.role)}</span>
            {!active ? <Badge variant="secondary">Deactivated</Badge> : null}
            {isSelf ? <Badge variant="outline">You</Badge> : null}
            {notSignedInYet(person, signInMode) ? (
              <span className="text-[13px] text-muted-foreground">Not signed in yet</span>
            ) : null}
          </>
        }
        actions={
          // Nobody changes their own role or deactivates themselves; the API refuses both.
          allowed && !isSelf ? (
            <>
              <Button variant="outline" onClick={() => actions.changeRole(person)}>
                Change role
              </Button>
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button variant="outline" size="icon" aria-label={`More actions for ${name}`}>
                    <MoreHorizontal />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  {active ? (
                    <DropdownMenuItem destructive onSelect={() => void actions.deactivatePerson(person)}>
                      <UserX /> Deactivate…
                    </DropdownMenuItem>
                  ) : (
                    <DropdownMenuItem onSelect={() => void actions.reactivatePerson(person)}>
                      <UserCheck /> Reactivate…
                    </DropdownMenuItem>
                  )}
                </DropdownMenuContent>
              </DropdownMenu>
            </>
          ) : null
        }
      />

      {!active ? (
        <Callout
          tone="neutral"
          title="Deactivated"
          action={
            allowed ? (
              <Button variant="outline" size="sm" onClick={() => void actions.reactivatePerson(person)}>
                <UserCheck /> Reactivate
              </Button>
            ) : null
          }
        >
          {name} cannot sign in, their API tokens do not work and scheduled work running as them fails.
          Nothing they own was deleted.
        </Callout>
      ) : null}
      {canManage && !allowed ? (
        <Callout tone="neutral">
          {person.role === "owner"
            ? "Only an owner can change another owner."
            : "This person's role has permissions that you do not have, so you cannot change their role or deactivate them."}
        </Callout>
      ) : null}

      <div className="grid gap-6 xl:grid-cols-[minmax(0,1fr)_21rem] xl:items-start">
        {/* Role and facts come first on a phone, so they are not below a long resource list. */}
        <div className="min-w-0 space-y-6 xl:col-start-2 xl:row-start-1">
          <OrganizationRole role={person.role} />
          <Facts person={person} signInMode={signInMode} />
        </div>
        <div className="min-w-0 space-y-8 xl:col-start-1 xl:row-start-1">
          <PersonTeams
            person={person}
            memberships={personMemberships}
            teams={teams.data ?? []}
            loading={memberships.isLoading || teams.isLoading}
            error={memberships.error ?? teams.error}
            canManage={canManage}
            managedTeamIds={managedTeamIds}
            licensed={licensed}
          />
          {memberships.data && teams.data ? (
            <PersonTeamResources memberships={personMemberships} teams={teams.data} />
          ) : null}
        </div>
      </div>

      {actions.dialog}
    </div>
  );
}
