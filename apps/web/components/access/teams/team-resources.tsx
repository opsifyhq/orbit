"use client";

import Link from "next/link";
import { useMemo, useState } from "react";
import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Boxes, ChevronDown, Pencil, Plus } from "lucide-react";
import { toast } from "sonner";

import { ResourceAccessFields } from "@/components/resource-access-fields";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Disclosure } from "@/components/ui/disclosure";
import { EmptyState } from "@/components/ui/empty-state";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Section } from "@/components/ui/section";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import {
  ACCESS_DOCS,
  ACCESS_ROUTES,
  TEAM_RESOURCE_TYPES,
  VISIBILITY_RULES,
  accessLevelLabel,
  teamResourceTypeLabel,
  visibilityLabel,
} from "@/lib/access";
import {
  listTeamResources,
  type AccessTeam,
  type TeamAccessSummary,
  type TeamResourceItem,
} from "@/lib/access-teams";
import { request } from "@/lib/http";
import { humanizeIdentifier } from "@/lib/presentation";
import { useAllAgents } from "@/lib/queries";
import { queryKeys, sharingInvalidationKeys } from "@/lib/query-keys";
import { listAgentTeams } from "@/lib/teams";
import { cn, formatDateTime, relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

import { LicenceNote } from "./licence-note";


/** The strongest thing the caller may do, as one label: manage implies run implies view. */
function accessSummary(levels: string[]): string {
  for (const level of ["manage", "use", "view"]) {
    if (levels.includes(level)) return accessLevelLabel(level);
  }
  return "No access";
}

type TriggerTarget = { agentId?: string | null; agentTeamId?: string | null; kind: string };

function resourceHref(item: TeamResourceItem, trigger?: TriggerTarget): string {
  switch (item.resourceType) {
    case "agents":
      return `/agents/${item.id}`;
    case "skills":
      return `/skills/${item.id}`;
    case "connections":
      return `/connections/${item.id}`;
    case "agent_teams":
      return `/agent-teams/${item.id}`;
    case "worker_profiles":
      return `/workers?edit=${item.id}`;
    case "providers":
      return "/models";
    case "env_mappings":
      return `/environments/${item.id}`;
    case "triggers":
      if (trigger?.agentId) return `/agents/${trigger.agentId}`;
      if (trigger?.agentTeamId) return `/agent-teams/${trigger.agentTeamId}`;
      return "/agents";
    case "tool_policies":
      return "/workers";
    default:
      return ACCESS_ROUTES.teams;
  }
}

/**
 * Triggers have no name of their own (the API sends "schedule trigger"); name them after
 * their kind and the agent or agent team they start.
 */
function useTriggerTargets(enabled: boolean) {
  const triggers = useQuery({
    queryKey: ["triggers", "all"],
    queryFn: () =>
      request<{ items: Array<TriggerTarget & { id: string }> }>("/api/v1/triggers?limit=500").then(
        (page) => page.items,
      ),
    enabled,
    staleTime: 60_000,
  });
  const agents = useAllAgents({ enabled });
  const agentTeams = useQuery({ queryKey: queryKeys.agentTeams, queryFn: listAgentTeams, enabled });
  return useMemo(() => {
    const byId = new Map((triggers.data ?? []).map((trigger) => [trigger.id, trigger]));
    const agentNames = new Map((agents.data?.items ?? []).map((agent) => [agent.id, agent.name]));
    const teamNames = new Map((agentTeams.data ?? []).map((team) => [team.id, team.name]));
    return {
      target: (id: string) => byId.get(id),
      label(item: TeamResourceItem) {
        const trigger = byId.get(item.id);
        const kind = humanizeIdentifier(trigger?.kind ?? item.name.replace(/ trigger$/, ""));
        const base = `${kind.charAt(0).toUpperCase()}${kind.slice(1)} trigger`;
        const owner = trigger?.agentId
          ? agentNames.get(trigger.agentId)
          : trigger?.agentTeamId
            ? teamNames.get(trigger.agentTeamId)
            : undefined;
        return owner ? `${base} · ${owner}` : base;
      },
    };
  }, [triggers.data, agents.data, agentTeams.data]);
}

export function TeamResources({
  team,
  teamId,
  teams,
  summary,
  initialType,
  explainerOpen,
  ownershipLicensed,
  canWriteSettings,
  isDefault,
}: {
  isDefault: boolean;
  team: AccessTeam | undefined;
  teamId: string;
  teams: AccessTeam[] | undefined;
  summary: TeamAccessSummary | undefined;
  initialType?: string;
  explainerOpen?: boolean;
  ownershipLicensed: boolean;
  canWriteSettings: boolean;
}) {
  const queryClient = useQueryClient();
  const [type, setType] = useState(initialType ?? "");
  const [editing, setEditing] = useState<TeamResourceItem | null>(null);
  const [adding, setAdding] = useState(false);
  const resources = useInfiniteQuery({
    queryKey: ["team-resources", teamId, "list", type],
    queryFn: ({ pageParam }) =>
      listTeamResources(teamId, { type: type || undefined, cursor: pageParam, limit: 25 }),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (lastPage) => lastPage.nextCursor ?? undefined,
    enabled: Boolean(teamId),
  });

  const items = useMemo(() => resources.data?.pages.flatMap((page) => page.items) ?? [], [resources.data]);
  const grouped = useMemo(() => {
    const map = new Map<string, TeamResourceItem[]>();
    for (const item of items) {
      const group = map.get(item.resourceType) ?? [];
      group.push(item);
      map.set(item.resourceType, group);
    }
    const order = TEAM_RESOURCE_TYPES.map((entry) => entry.value as string);
    return [...map.entries()].sort(([a], [b]) => order.indexOf(a) - order.indexOf(b));
  }, [items]);
  const triggers = useTriggerTargets(items.some((item) => item.resourceType === "triggers"));

  // Only types this team has anything of; the selected one stays even if it empties.
  const typeOptions = TEAM_RESOURCE_TYPES.filter(
    (entry) => entry.value === type || (summary?.resources[entry.countKey] ?? 0) > 0,
  );
  const canEditAccess = ownershipLicensed && canWriteSettings;
  const teamName = team?.name ?? "this access team";
  const total = resources.data?.pages[0]?.total;

  return (
    <div className="space-y-5">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-end sm:justify-between">
        <div className="flex flex-col gap-1 sm:flex-row sm:items-end sm:gap-4">
          {typeOptions.length > 1 || type ? (
            <Field label="Resource type" htmlFor="team-resource-type" className="sm:w-56">
              <Select id="team-resource-type" value={type} onChange={(event) => setType(event.target.value)}>
                <option value="">All types</option>
                {typeOptions.map((entry) => (
                  <option key={entry.value} value={entry.value}>
                    {entry.label}
                  </option>
                ))}
              </Select>
            </Field>
          ) : null}
          {total !== undefined ? (
            <p className="text-[13px] text-muted-foreground sm:pb-2.5">
              {total} {total === 1 ? "resource" : "resources"}
            </p>
          ) : null}
        </div>
        {canWriteSettings ? (
          <Button variant="outline" onClick={() => setAdding(true)} disabled={!ownershipLicensed}>
            <Plus /> Add resources
          </Button>
        ) : null}
      </div>
      {canWriteSettings && !ownershipLicensed ? (
        <LicenceNote>
          Giving resources to an access team needs a license with access teams and resource permissions.
        </LicenceNote>
      ) : null}

      {resources.isLoading ? (
        <Card className="p-5">
          <Skeleton className="h-48" />
        </Card>
      ) : resources.isError ? (
        <Callout tone="danger" title="Could not load resources">
          {errorMessage(resources.error)}
        </Callout>
      ) : grouped.length === 0 ? (
        <EmptyState
          icon={<Boxes />}
          title={type ? `No ${teamResourceTypeLabel(type).toLowerCase()} here` : "No resources yet"}
          description={
            type
              ? "Nothing of this type is owned by this access team or shared with the whole organization."
              : `Nothing is owned by ${teamName} yet. Add resources to make it their owner.`
          }
          action={
            type ? (
              <Button variant="outline" onClick={() => setType("")}>
                Show all types
              </Button>
            ) : canEditAccess ? (
              <Button variant="outline" onClick={() => setAdding(true)}>
                <Plus /> Add resources
              </Button>
            ) : undefined
          }
        />
      ) : (
        <div className="space-y-6">
          {grouped.map(([resource, group]) => (
            <Section key={resource} title={teamResourceTypeLabel(resource)} count={group.length}>
              <Card className="overflow-hidden">
                <ul className="divide-y">
                  {group.map((item) => (
                    <ResourceRow
                      key={`${item.resourceType}-${item.id}`}
                      item={item}
                      teamId={teamId}
                      teams={teams}
                      // Owned here yet visible to everyone: wider than the team, unless this is
                      // the Default access team, which is organization-wide by design.
                      wide={!isDefault && item.isOwnerTeam && item.visibility === "org"}
                      name={item.resourceType === "triggers" ? triggers.label(item) : item.name}
                      href={resourceHref(item, triggers.target(item.id))}
                      onEdit={
                        canEditAccess && item.effectiveAccess.includes("manage")
                          ? () => setEditing(item)
                          : undefined
                      }
                    />
                  ))}
                </ul>
              </Card>
            </Section>
          ))}
          {resources.hasNextPage ? (
            <Button
              variant="outline"
              loading={resources.isFetchingNextPage}
              onClick={() => void resources.fetchNextPage()}
            >
              Load more
            </Button>
          ) : null}
        </div>
      )}

      <Disclosure
        title="How access works"
        summary="Visibility, team roles and admins"
        defaultOpen={explainerOpen}
      >
        <dl className="space-y-3">
          {VISIBILITY_RULES.map((rule) => (
            <div key={rule.value}>
              <dt className="text-sm font-medium">{rule.label}</dt>
              <dd className="mt-0.5 text-[13px] text-muted-foreground">{rule.detail}</dd>
            </div>
          ))}
        </dl>
        <p className="text-[13px] text-muted-foreground">
          Within the owning access team, each member&apos;s team role decides whether they can view,
          run or manage a resource (see Members). Organization owners and admins can view and manage
          everything. Strict team isolation, set under{" "}
          <Link href={ACCESS_ROUTES.policy} className="font-medium text-foreground underline underline-offset-2">
            Access → Policy
          </Link>
          , hides a team-owned resource from other teams even when its visibility is Organization.
          This list shows what {teamName} owns plus organization-wide resources with no owning team;
          outputs are delivery records, not shareable resources, so they are not listed.
        </p>
        <Link
          href={ACCESS_DOCS.accessTeams}
          className="inline-block text-[13px] font-medium underline underline-offset-2"
        >
          How access teams work
        </Link>
      </Disclosure>

      {editing ? (
        <AccessEditorDialog
          item={editing}
          name={editing.resourceType === "triggers" ? triggers.label(editing) : editing.name}
          onClose={() => setEditing(null)}
        />
      ) : null}
      {adding ? (
        <AddResourcesDialog
          teamId={teamId}
          teamName={teamName}
          teams={teams ?? []}
          initialType={type && ADDABLE_TYPES.some((entry) => entry.value === type) ? type : "agents"}
          onClose={() => setAdding(false)}
          onDone={() => void queryClient.invalidateQueries({ queryKey: ["team-resources", teamId] })}
        />
      ) : null}
    </div>
  );
}

function ResourceRow({
  item,
  teamId,
  teams,
  name,
  href,
  onEdit,
  wide,
}: {
  wide: boolean;
  item: TeamResourceItem;
  teamId: string;
  teams: AccessTeam[] | undefined;
  name: string;
  href: string;
  onEdit?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const ownedHere = item.ownerTeamId === teamId;
  const ownerTeamName = item.ownerTeamId
    ? (teams?.find((candidate) => candidate.id === item.ownerTeamId)?.name ??
      (teams ? "An access team you cannot see" : "…"))
    : null;

  return (
    <li className="px-4 py-3 sm:px-5">
      <div className="flex items-start gap-3">
        <div className="min-w-0 flex-1">
          <Link href={href} className="break-words text-sm font-medium hover:underline">
            {name}
          </Link>
          <div className="mt-1 flex flex-wrap items-center gap-1.5">
            <Badge variant={wide ? "warning" : "secondary"}>{visibilityLabel(item.visibility)}</Badge>
            <span className="text-[13px] text-muted-foreground">
              You: {accessSummary(item.effectiveAccess).toLowerCase()}
            </span>
          </div>
          <dl
            id={`resource-details-${item.id}`}
            className={cn(
              "mt-2 gap-x-6 gap-y-1 text-[13px] sm:flex sm:flex-wrap",
              open ? "grid" : "hidden",
            )}
          >
            {item.ownerName ? (
              <div className="flex gap-1.5">
                <dt className="text-muted-foreground">Owner</dt>
                <dd className="break-words">{item.ownerName}</dd>
              </div>
            ) : null}
            {ownedHere ? null : (
              <div className="flex gap-1.5">
                <dt className="text-muted-foreground">Owning access team</dt>
                <dd className="break-words">{ownerTeamName ?? "None, shared with everyone"}</dd>
              </div>
            )}
            <div className="flex gap-1.5">
              <dt className="text-muted-foreground">Updated</dt>
              <dd title={formatDateTime(item.updatedAt)}>{relativeTime(item.updatedAt)}</dd>
            </div>
          </dl>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {onEdit ? (
            <Button size="sm" variant="outline" onClick={onEdit} aria-label={`Edit access for ${name}`}>
              <Pencil /> <span className="hidden sm:inline">Access</span>
            </Button>
          ) : null}
          <Button
            size="icon-sm"
            variant="ghost"
            className="sm:hidden"
            aria-expanded={open}
            aria-controls={`resource-details-${item.id}`}
            aria-label={open ? `Hide details for ${name}` : `Show details for ${name}`}
            onClick={() => setOpen((value) => !value)}
          >
            <ChevronDown className={cn("transition-transform", open && "rotate-180")} />
          </Button>
        </div>
      </div>
    </li>
  );
}

/** The resource page's own access editor, in a dialog. It saves on its own button. */
function AccessEditorDialog({
  item,
  name,
  onClose,
}: {
  item: TeamResourceItem;
  name: string;
  onClose: () => void;
}) {
  const [dirty, setDirty] = useState(false);
  return (
    <Dialog open onOpenChange={(next) => !next && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Access to {name}</DialogTitle>
          <DialogDescription>
            Who can see and use it. Organization owners and admins always can. Changes are checked
            by the platform and recorded in the audit log.
          </DialogDescription>
        </DialogHeader>
        <ResourceAccessFields bare resource={item.resourceType} resourceId={item.id} onDirtyChange={setDirty} />
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            {dirty ? "Discard changes" : "Close"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** Types the bulk sharing API accepts and that have a list to pick from. */
const ADDABLE_TYPES = [
  { value: "agents", label: "Agents", path: "agents" },
  { value: "agent_teams", label: "Agent teams", path: "agent-teams" },
  { value: "skills", label: "Skills", path: "skills" },
  { value: "connections", label: "Connections", path: "connections" },
  { value: "providers", label: "Model providers", path: "providers" },
  { value: "env_mappings", label: "Environments", path: "env-mappings" },
  { value: "worker_profiles", label: "Worker profiles", path: "worker-profiles" },
] as const;

type Shareable = { id: string; name: string; ownerTeamId?: string | null; visibility: string };

/** The agent list API pages at 100; the others accept 500. */
async function listShareable(path: string): Promise<Shareable[]> {
  if (path !== "agents") {
    return request<{ items: Shareable[] }>(`/api/v1/${path}?limit=500`).then((page) => page.items);
  }
  const items: Shareable[] = [];
  let cursor: string | undefined;
  for (let page = 0; page < 10; page += 1) {
    const result = await request<{ items: Shareable[]; nextCursor?: string | null }>(
      `/api/v1/agents?limit=100${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ""}`,
    );
    items.push(...result.items);
    cursor = result.nextCursor ?? undefined;
    if (!cursor || !result.items.length) break;
  }
  return items;
}

type BulkResult = { updated: string[]; failed: Array<{ id: string; message: string }> };

/** Choose resources and make this access team their owner. */
function AddResourcesDialog({
  teamId,
  teamName,
  teams,
  initialType,
  onClose,
  onDone,
}: {
  teamId: string;
  teamName: string;
  teams: AccessTeam[];
  initialType: string;
  onClose: () => void;
  onDone: () => void;
}) {
  const queryClient = useQueryClient();
  const [type, setType] = useState(initialType);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [visibility, setVisibility] = useState("");
  const path = ADDABLE_TYPES.find((entry) => entry.value === type)?.path ?? "agents";
  const list = useQuery({
    queryKey: ["team-add-resources", type],
    queryFn: () => listShareable(path),
  });

  const candidates = (list.data ?? []).filter((item) => item.ownerTeamId !== teamId);
  const needle = query.trim().toLowerCase();
  const visible = needle ? candidates.filter((item) => item.name.toLowerCase().includes(needle)) : candidates;
  const chosen = visible.filter((item) => selected.has(item.id));
  const ownerTeamLabel = (id: string) => teams.find((candidate) => candidate.id === id)?.name ?? "another access team";

  const save = useMutation({
    mutationFn: () =>
      request<BulkResult>(`/api/v1/sharing/${type}/bulk`, {
        method: "PATCH",
        body: JSON.stringify({
          ids: chosen.map((item) => item.id),
          ownerTeamId: teamId,
          ...(visibility ? { visibility } : {}),
        }),
      }),
    onSuccess: (result) => {
      if (result.failed.length) {
        toast.warning(`${result.updated.length} moved, ${result.failed.length} not changed`, {
          description: result.failed[0]?.message,
        });
      } else {
        toast.success(
          `${teamName} now owns ${result.updated.length} ${result.updated.length === 1 ? "resource" : "resources"}`,
        );
      }
      for (const id of result.updated) {
        for (const key of sharingInvalidationKeys(type, id)) void queryClient.invalidateQueries({ queryKey: key });
      }
      void queryClient.invalidateQueries({ queryKey: ["team-add-resources"] });
      onDone();
      onClose();
    },
    onError: (error) => toast.error(errorMessage(error)),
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
    <Dialog open onOpenChange={(next) => !next && onClose()}>
      <DialogContent className="max-w-xl">
        <DialogHeader>
          <DialogTitle>Add resources to {teamName}</DialogTitle>
          <DialogDescription>
            {teamName} becomes the owner: its managers can change their access, and with Team
            visibility only its members see them. Resources you cannot manage are left unchanged.
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-3">
          <div className="grid gap-3 sm:grid-cols-2">
            <Field label="Resource type" htmlFor="add-resources-type">
              <Select
                id="add-resources-type"
                value={type}
                onChange={(event) => {
                  setType(event.target.value);
                  setSelected(new Set());
                  setQuery("");
                }}
              >
                {ADDABLE_TYPES.map((entry) => (
                  <option key={entry.value} value={entry.value}>
                    {entry.label}
                  </option>
                ))}
              </Select>
            </Field>
            <Field label="Search" htmlFor="add-resources-search">
              <Input
                id="add-resources-search"
                type="search"
                placeholder="Filter by name"
                value={query}
                onChange={(event) => setQuery(event.target.value)}
              />
            </Field>
          </div>
          {list.isLoading ? (
            <Skeleton className="h-40" />
          ) : list.isError ? (
            <Callout tone="danger" title="Could not load resources">
              {errorMessage(list.error)}
            </Callout>
          ) : (
            <ul aria-label="Resources to add" className="max-h-72 divide-y overflow-y-auto rounded-lg border">
              {visible.map((item) => (
                <li key={item.id}>
                  <label className="flex min-h-11 cursor-pointer items-center gap-3 px-3 py-2 hover:bg-muted/50">
                    <Checkbox checked={selected.has(item.id)} onChange={() => toggle(item.id)} />
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-sm">{item.name}</span>
                      <span className="block truncate text-[13px] text-muted-foreground">
                        {item.ownerTeamId ? `Owned by ${ownerTeamLabel(item.ownerTeamId)}` : "No owning access team"} ·{" "}
                        {visibilityLabel(item.visibility)}
                      </span>
                    </span>
                  </label>
                </li>
              ))}
              {visible.length === 0 ? (
                <li className="px-3 py-3 text-[13px] text-muted-foreground">
                  {candidates.length === 0
                    ? `Every ${ADDABLE_TYPES.find((entry) => entry.value === type)?.label.toLowerCase() ?? "resource"} you can see is already owned by ${teamName}.`
                    : `Nothing matches “${query}”.`}
                </li>
              ) : null}
            </ul>
          )}
          <Field
            label="Visibility"
            htmlFor="add-resources-visibility"
            hint="Team limits them to members of this access team; owners and admins always see them."
          >
            <Select
              id="add-resources-visibility"
              value={visibility}
              onChange={(event) => setVisibility(event.target.value)}
            >
              <option value="">Keep each resource&apos;s visibility</option>
              {VISIBILITY_RULES.map((rule) => (
                <option key={rule.value} value={rule.value}>
                  {rule.label}
                </option>
              ))}
            </Select>
          </Field>
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            Cancel
          </Button>
          <Button disabled={chosen.length === 0} loading={save.isPending} onClick={() => save.mutate()}>
            {chosen.length ? `Add ${chosen.length} ${chosen.length === 1 ? "resource" : "resources"}` : "Add resources"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
