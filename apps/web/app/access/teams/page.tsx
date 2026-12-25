"use client";

import Link from "next/link";
import { useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { MoreHorizontal, Plus, Trash2, Users } from "lucide-react";
import { toast } from "sonner";

import { LicenceNote } from "@/components/access/teams/licence-note";
import { isDefaultTeam, useTeamAccess } from "@/components/access/teams/use-team-access";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { Card } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { EmptyState } from "@/components/ui/empty-state";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { HEADER_PRIMARY } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { ACCESS_DOCS, ACCESS_ROUTES, teamRoleLabel } from "@/lib/access";
import {
  createAccessTeam,
  deleteAccessTeam,
  listAccessTeams,
  type AccessTeam,
  type TeamMemberRecord,
} from "@/lib/access-teams";
import { request } from "@/lib/http";
import { cn, formatDateTime, relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

function slugify(value: string) {
  return value
    .toLowerCase()
    .trim()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

export default function AccessTeamsPage() {
  const access = useTeamAccess();
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const teams = useQuery({ queryKey: ["access-teams"], queryFn: listAccessTeams });
  // Every membership the caller may see, in one call: member counts and the caller's role.
  const memberships = useQuery({
    queryKey: ["team-memberships"],
    queryFn: () => request<TeamMemberRecord[]>("/api/v1/team-memberships"),
    staleTime: 30_000,
  });
  const [open, setOpen] = useState(false);

  const byTeam = useMemo(() => {
    const map = new Map<string, { count: number; myRole?: string }>();
    for (const member of memberships.data ?? []) {
      const entry = map.get(member.teamId) ?? { count: 0 };
      entry.count += 1;
      if (member.userId === access.userId) entry.myRole = member.role;
      map.set(member.teamId, entry);
    }
    return map;
  }, [memberships.data, access.userId]);

  const remove = useMutation({
    mutationFn: deleteAccessTeam,
    onSuccess: () => {
      toast.success("Access team deleted");
      void queryClient.invalidateQueries({ queryKey: ["access-teams"] });
      void queryClient.invalidateQueries({ queryKey: ["team-memberships"] });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  async function deleteTeam(team: AccessTeam) {
    const ok = await confirm({
      title: `Delete access team ${team.name}?`,
      description:
        "A team that still owns agents, connections or other resources cannot be deleted: move or delete those first. Its members lose their membership. This cannot be undone.",
      confirmLabel: "Delete access team",
      destructive: true,
    });
    if (ok) remove.mutate(team.id);
  }

  const canCreate = access.canWriteSettings;
  const canDelete = access.canWriteSettings && access.teamsLicensed;

  return (
    <div className="space-y-5">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between sm:gap-6">
        <p className="max-w-[68ch] text-sm text-muted-foreground">
          An access team owns agents, skills, connections and other resources and decides who can see
          and change them. It never runs anything; groups of agents that work together are{" "}
          <Link href="/agent-teams" className="font-medium text-foreground underline underline-offset-2">
            Agent teams
          </Link>
          .{" "}
          <Link href={ACCESS_DOCS.accessTeams} className="font-medium text-foreground underline underline-offset-2">
            How access teams work
          </Link>
        </p>
        {canCreate ? (
          <Button className={cn("shrink-0", HEADER_PRIMARY)} onClick={() => setOpen(true)} disabled={!access.teamsLicensed}>
            <Plus /> New access team
          </Button>
        ) : null}
      </div>

      {canCreate && !access.teamsLicensed ? (
        <LicenceNote>
          Everyone is in the Default access team. Creating more access teams and changing their
          members needs a license with the access teams feature.
        </LicenceNote>
      ) : null}

      <StaleNotice what="This list" query={teams} />
      {teams.isLoading ? (
        <Card className="overflow-hidden">
          {Array.from({ length: 3 }).map((_, index) => (
            <div key={index} className="border-b px-5 py-3.5 last:border-b-0">
              <Skeleton className="h-9" />
            </div>
          ))}
        </Card>
      ) : teams.isLoadingError ? (
        <LoadError title="Access teams could not be loaded" query={teams} />
      ) : !teams.data?.length ? (
        <EmptyState
          icon={<Users />}
          title="No access teams you can see"
          description="Access teams you belong to appear here. Ask a manager of the team, or an Owner or Admin, to add you to one."
          action={
            canCreate ? (
              <Button variant="outline" onClick={() => setOpen(true)} disabled={!access.teamsLicensed}>
                <Plus /> New access team
              </Button>
            ) : undefined
          }
        />
      ) : (
        <Card className="overflow-hidden">
          <ul className="divide-y">
            {teams.data.map((team) => {
              const stats = byTeam.get(team.id);
              const count = stats?.count ?? 0;
              return (
                <li
                  key={team.id}
                  className="relative flex items-center gap-3 px-4 py-3.5 transition-colors hover:bg-muted/40 sm:px-5"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <Link
                        href={ACCESS_ROUTES.team(team.id)}
                        className="truncate text-sm font-semibold after:absolute after:inset-0 focus-visible:outline-none focus-visible:after:outline focus-visible:after:outline-2 focus-visible:after:-outline-offset-2 focus-visible:after:outline-ring"
                      >
                        {team.name}
                      </Link>
                      {/* Marks the default team only when its name does not already say so. */}
                      {isDefaultTeam(team) && team.name.trim().toLowerCase() !== "default" ? (
                        <Badge variant="secondary">Default</Badge>
                      ) : null}
                    </div>
                    <p className="mt-0.5 flex flex-wrap gap-x-3 text-[13px] text-muted-foreground">
                      {memberships.isSuccess ? (
                        <span className="tabular">
                          {count} {count === 1 ? "member" : "members"}
                        </span>
                      ) : null}
                      {stats?.myRole ? <span>You: {teamRoleLabel(stats.myRole)}</span> : null}
                      <span title={formatDateTime(team.updatedAt)}>Updated {relativeTime(team.updatedAt)}</span>
                    </p>
                  </div>
                  <div className="relative flex shrink-0 items-center gap-1">
                    <Button asChild size="sm" variant="ghost" className="hidden sm:inline-flex">
                      <Link href={ACCESS_ROUTES.team(team.id, "members")}>Members</Link>
                    </Button>
                    {canDelete && !isDefaultTeam(team) ? (
                      <DropdownMenu>
                        <DropdownMenuTrigger asChild>
                          <Button size="icon-sm" variant="ghost" aria-label={`More actions for ${team.name}`}>
                            <MoreHorizontal />
                          </Button>
                        </DropdownMenuTrigger>
                        <DropdownMenuContent align="end">
                          <DropdownMenuItem asChild>
                            <Link href={ACCESS_ROUTES.team(team.id, "members")}>
                              <Users /> Members
                            </Link>
                          </DropdownMenuItem>
                          <DropdownMenuSeparator />
                          <DropdownMenuItem destructive onSelect={() => void deleteTeam(team)}>
                            <Trash2 /> Delete access team
                          </DropdownMenuItem>
                        </DropdownMenuContent>
                      </DropdownMenu>
                    ) : null}
                  </div>
                </li>
              );
            })}
          </ul>
        </Card>
      )}

      {open ? <NewAccessTeamDialog onClose={() => setOpen(false)} /> : null}
    </div>
  );
}

function NewAccessTeamDialog({ onClose }: { onClose: () => void }) {
  const queryClient = useQueryClient();
  const [name, setName] = useState("");
  const [slug, setSlug] = useState("");
  const [slugTouched, setSlugTouched] = useState(false);

  const create = useMutation({
    mutationFn: () => createAccessTeam({ name: name.trim(), slug: slug.trim() || slugify(name) }),
    onSuccess: () => {
      toast.success("Access team created");
      void queryClient.invalidateQueries({ queryKey: ["access-teams"] });
      void queryClient.invalidateQueries({ queryKey: ["team-memberships"] });
      onClose();
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  return (
    <Dialog open onOpenChange={(next) => !next && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>New access team</DialogTitle>
          <DialogDescription>
            You become its manager. Add people and resources from its page afterwards.
          </DialogDescription>
        </DialogHeader>
        <form
          className="space-y-4"
          onSubmit={(event) => {
            event.preventDefault();
            if (name.trim() && !create.isPending) create.mutate();
          }}
        >
          <Field label="Name" htmlFor="team-name">
            <Input
              id="team-name"
              value={name}
              placeholder="For example: Platform engineering"
              autoFocus
              onChange={(event) => {
                setName(event.target.value);
                if (!slugTouched) setSlug(slugify(event.target.value));
              }}
            />
          </Field>
          <Field
            label="Slug"
            htmlFor="team-slug"
            hint="Used in SSO group mappings. Filled in from the name."
          >
            <Input
              id="team-slug"
              className="font-mono"
              value={slug}
              onChange={(event) => {
                setSlugTouched(true);
                setSlug(event.target.value);
              }}
            />
          </Field>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" loading={create.isPending} disabled={!name.trim()}>
              Create access team
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
