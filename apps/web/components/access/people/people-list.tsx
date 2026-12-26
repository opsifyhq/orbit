"use client";

import Link from "next/link";
import { MoreHorizontal, ShieldCheck, UserCheck, UserRound, UserX } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { CellLabel, ROW_LINK } from "@/components/ui/resource-list";
import { TagList } from "@/components/ui/tag-list";
import { ACCESS_ROUTES, orgRoleLabel, teamRoleLabel } from "@/lib/access";
import { cn } from "@/lib/utils";

import { notSignedInYet, personName, statusLabel, type AccessTeam, type Membership, type Person } from "./data";

// Columns follow the list's own width (container queries), as the registry lists do: one
// block on a phone, a role column from 40rem, access teams from 60rem. With manage rights a
// narrow actions column holds the row menu. Class names are written out for Tailwind.
const GRID_MANAGE =
  "grid grid-cols-[minmax(0,1fr)_auto] items-start gap-x-3 gap-y-2 px-4 sm:px-5 [@container(min-width:40rem)]:items-center [@container(min-width:40rem)]:grid-cols-[minmax(0,1fr)_9rem_2rem] [@container(min-width:40rem)]:gap-x-4 [@container(min-width:60rem)]:grid-cols-[minmax(0,1fr)_9rem_minmax(0,18rem)_2rem]";
const GRID_READ =
  "grid grid-cols-[minmax(0,1fr)] items-start gap-x-3 gap-y-2 px-4 sm:px-5 [@container(min-width:40rem)]:items-center [@container(min-width:40rem)]:grid-cols-[minmax(0,1fr)_9rem] [@container(min-width:40rem)]:gap-x-4 [@container(min-width:60rem)]:grid-cols-[minmax(0,1fr)_9rem_minmax(0,18rem)]";

export interface PersonRowActions {
  changeRole: (person: Person) => void;
  deactivatePerson: (person: Person) => void;
  reactivatePerson: (person: Person) => void;
}

export function PeopleList({
  people,
  membershipsByUser,
  teamsById,
  myId,
  canAct,
  signInMode,
  actions,
}: {
  people: Person[];
  membershipsByUser: Map<string, Membership[]>;
  teamsById: Map<string, AccessTeam>;
  myId?: string;
  /** Whether the signed-in person may change this person's role or status. */
  canAct: (person: Person) => boolean;
  signInMode?: string;
  /** Present only for people who may manage others; without it rows are read-only. */
  actions?: PersonRowActions;
}) {
  const grid = actions ? GRID_MANAGE : GRID_READ;
  return (
    <Card className="overflow-hidden [container-type:inline-size]">
      <div
        aria-hidden
        className={cn(
          grid,
          "hidden border-b bg-subtle py-2 text-xs font-medium text-muted-foreground [@container(min-width:40rem)]:grid",
        )}
      >
        <span>Person</span>
        <span>Organization role</span>
        <span className="hidden [@container(min-width:60rem)]:block">Access teams</span>
        {actions ? <span /> : null}
      </div>
      <ul>
        {people.map((person) => {
          const memberships = membershipsByUser.get(person.id) ?? [];
          const teamTags = memberships
            .map((membership) => {
              const team = teamsById.get(membership.teamId);
              if (!team) return null;
              return {
                key: membership.teamId,
                label: `${team.name} · ${teamRoleLabel(membership.role)}`,
                title: `${team.name}: ${teamRoleLabel(membership.role)}`,
              };
            })
            .filter((tag): tag is NonNullable<typeof tag> => tag !== null)
            .sort((a, b) => a.label.localeCompare(b.label));
          const teams = (
            <TagList items={teamTags} max={3} empty="No access teams" className="relative z-10 w-fit" />
          );
          const isSelf = person.id === myId;
          const inactive = person.status !== "active";
          return (
            <li key={person.id} className="group relative border-b last:border-b-0">
              <div className={cn(grid, "py-3.5 transition-colors group-hover:bg-muted/50")}>
                <div className="min-w-0">
                  <div className="flex min-w-0 items-center gap-2">
                    <Link
                      href={ACCESS_ROUTES.person(person.id)}
                      className={cn(ROW_LINK, inactive && "text-muted-foreground")}
                    >
                      {personName(person)}
                    </Link>
                    {isSelf ? <Badge variant="outline">You</Badge> : null}
                  </div>
                  {person.displayName && person.displayName !== person.email ? (
                    <p className="truncate text-[13px] text-muted-foreground">{person.email}</p>
                  ) : null}
                  <div className="mt-1.5 flex flex-wrap items-center gap-x-2 gap-y-1 text-[13px] empty:hidden">
                    <span className="font-medium [@container(min-width:40rem)]:hidden">
                      <CellLabel>Organization role</CellLabel>
                      {orgRoleLabel(person.role)}
                    </span>
                    {inactive ? (
<Badge variant="secondary">{statusLabel(person)}</Badge>
                    ) : null}
                    {notSignedInYet(person, signInMode) ? (
                      <span className="text-muted-foreground">Not signed in yet</span>
                    ) : null}
                  </div>
                  <div className="mt-2 [@container(min-width:60rem)]:hidden">
                    <span className="sr-only">Access teams: </span>
                    {teams}
                  </div>
                </div>
                <p className="hidden min-w-0 truncate text-[13px] [@container(min-width:40rem)]:block">
                  <CellLabel>Organization role</CellLabel>
                  {orgRoleLabel(person.role)}
                </p>
                <div className="hidden min-w-0 [@container(min-width:60rem)]:block">
                  <span className="sr-only">Access teams: </span>
                  {teams}
                </div>
                {actions ? (
                  <div className="relative z-10 -my-1 justify-self-end">
                    <RowMenu person={person} isSelf={isSelf} allowed={canAct(person)} actions={actions} />
                  </div>
                ) : null}
              </div>
            </li>
          );
        })}
      </ul>
    </Card>
  );
}

function RowMenu({
  person,
  isSelf,
  allowed,
  actions,
}: {
  person: Person;
  isSelf: boolean;
  allowed: boolean;
  actions: PersonRowActions;
}) {
  const name = personName(person);
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="icon-sm" aria-label={`Actions for ${name}`}>
          <MoreHorizontal />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        <DropdownMenuItem asChild>
          <Link href={ACCESS_ROUTES.person(person.id)}>
            <UserRound /> Open
          </Link>
        </DropdownMenuItem>
        {/* Nobody changes their own role; the API refuses it. */}
        {!isSelf ? (
          <DropdownMenuItem disabled={!allowed} onSelect={() => actions.changeRole(person)}>
            <ShieldCheck /> Change role…
          </DropdownMenuItem>
        ) : null}
        {!isSelf && allowed ? (
          <>
            <DropdownMenuSeparator />
            {person.status === "active" ? (
              <DropdownMenuItem destructive onSelect={() => actions.deactivatePerson(person)}>
                <UserX /> Deactivate…
              </DropdownMenuItem>
            ) : (
              <DropdownMenuItem onSelect={() => actions.reactivatePerson(person)}>
                <UserCheck /> Reactivate…
              </DropdownMenuItem>
            )}
          </>
        ) : null}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
