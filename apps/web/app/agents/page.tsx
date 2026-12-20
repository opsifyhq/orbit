"use client";

import { Suspense, useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import Link from "next/link";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Bot, ChevronDown, FileCode2, FileUp, Plus, RotateCcw, SlidersHorizontal } from "lucide-react";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { BulkActionsBar } from "@/components/bulk-actions-bar";
import { BulkAccessDialog } from "@/components/bulk-access-dialog";
import { Callout } from "@/components/ui/callout";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { EmptyState } from "@/components/ui/empty-state";
import { HEADER_PRIMARY, PageHeader } from "@/components/ui/page-header";
import { ImportPortableButton } from "@/components/import-portable-dialog";
import { ImportOpenCodeButton } from "@/components/import-opencode-button";
import { Segmented } from "@/components/ui/segmented";
import { Select } from "@/components/ui/select";
import { ListCard, ListCount, ListSkeleton, SearchField, toggleId } from "@/components/ui/resource-list";
import { AgentRow } from "@/components/agents/agent-row";
import { useConfirmAgentDelete } from "@/components/agents/use-confirm-agent-delete";
import { api } from "@/lib/api";
import {
  ACCESS_LABEL,
  DEFAULT_PARAMS,
  countQuery,
  describeFilters,
  hasAnyFilter,
  listQuery,
  readParams,
  secondaryFilterCount,
  sortAgents,
  SORT_LABEL,
  STATUS_LABEL,
  writeParams,
  type AgentListParams,
  type AgentSort,
  type AgentStatusFilter,
} from "@/lib/agent-list";
import { docRoute } from "@/lib/docs";
import { queryKeys, unwrap, useAgentCounts, useAgentList } from "@/lib/queries";
import { listAccessTeams } from "@/lib/access-teams";
import { errorMessage } from "@orbit/api-client";
import { deleteFailureMessage } from "@/lib/delete-impact";

const STATUSES = Object.keys(STATUS_LABEL) as AgentStatusFilter[];

export default function AgentsPage() {
  // useSearchParams needs a Suspense boundary so the page can still prerender.
  return (
    <Suspense fallback={<ListSkeleton />}>
      <Agents />
    </Suspense>
  );
}

function Agents() {
  const router = useRouter();
  const pathname = usePathname();
  const searchParams = useSearchParams();
  const params = useMemo(() => readParams(searchParams), [searchParams]);
  const queryClient = useQueryClient();
  const confirmAgentDelete = useConfirmAgentDelete();
  // Creating, importing, restoring, deleting and the bulk actions are for roles that can
  // change agents. Changing access in bulk is for roles that can change settings.
  const canWrite = useCan("agents:write");
  const canShare = useCan("settings:write");
  const canSelect = canWrite.allowed || canShare.allowed;

  // The search box answers each keystroke; the URL (and the API) follow shortly after.
  const [query, setQuery] = useState(params.q);
  const [filtersOpen, setFiltersOpen] = useState(() => secondaryFilterCount(params) > 0);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [bulkOpen, setBulkOpen] = useState(false);

  function navigate(next: AgentListParams) {
    const search = writeParams(next);
    router.replace(search ? `${pathname}?${search}` : pathname, { scroll: false });
  }
  function update(change: Partial<AgentListParams>) {
    navigate({ ...params, q: query, ...change });
  }
  function resetFilters() {
    setQuery("");
    navigate({ ...DEFAULT_PARAMS, sort: params.sort });
  }

  useEffect(() => {
    if (query === params.q) return;
    const timer = window.setTimeout(() => navigate({ ...params, q: query }), 250);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- only the typed text schedules a write
  }, [query]);

  const agents = useAgentList(listQuery(params));
  const counts = useAgentCounts(countQuery(params));
  const teams = useQuery({ queryKey: ["access-teams"], queryFn: listAccessTeams, staleTime: 60_000 });

  const invalidateAgents = () => queryClient.invalidateQueries({ queryKey: queryKeys.agents() });

  const hardDelete = useMutation({
    mutationFn: async (agentId: string) =>
      unwrap(
        await api.DELETE("/api/v1/agents/{agent_id}", {
          params: { path: { agent_id: agentId }, query: { hard: true } },
        }),
      ),
    onSuccess: () => {
      toast.success("Agent deleted");
      void invalidateAgents();
    },
    onError: (error) => toast.error(deleteFailureMessage("agent", error, errorMessage(error))),
  });

  const restore = useMutation({
    mutationFn: async (agentId: string) =>
      unwrap(
        await api.POST("/api/v1/agents/{agent_id}/activate", {
          params: { path: { agent_id: agentId } },
        }),
      ),
    onSuccess: () => {
      toast.success("Agent restored");
      void invalidateAgents();
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  const loaded = agents.data?.items;
  const visible = useMemo(() => sortAgents(loaded ?? [], params.sort), [loaded, params.sort]);
  const total = agents.data?.total ?? 0;
  const statusCount = (status: AgentStatusFilter): number | undefined => {
    const data = counts.data;
    if (!data) return undefined;
    if (status === "current") return data.draft + data.active + data.paused;
    return data[status];
  };
  // No agent at all, not just none in this view: the first-run state.
  const noAgents =
    counts.data !== undefined &&
    !params.q.trim() &&
    secondaryFilterCount(params) === 0 &&
    counts.data.draft + counts.data.active + counts.data.paused + counts.data.archived === 0;
  const teamName = (id: string) => teams.data?.find((team) => team.id === id)?.name ?? "the selected team";
  const secondary = secondaryFilterCount(params);
  const live = { ...params, q: query };

  // Bulk actions only ever touch rows that are on screen: a selection made under
  // another filter or search must not be archived or deleted unseen.
  const selectedVisible = useMemo(() => visible.filter((agent) => selected.has(agent.id)), [visible, selected]);
  const selectedIds = useMemo(() => selectedVisible.map((agent) => agent.id), [selectedVisible]);
  const allShownSelected = visible.length > 0 && selectedIds.length === visible.length;
  const toggleAllShown = (checked: boolean) =>
    setSelected(
      checked
        ? new Set([...selected, ...visible.map((agent) => agent.id)])
        : new Set([...selected].filter((id) => !visible.some((agent) => agent.id === id))),
    );

  const sortSelect = (className: string) => (
    <Select
      aria-label="Sort agents"
      value={params.sort}
      onChange={(event) => update({ sort: event.target.value as AgentSort })}
      className={className}
    >
      {(Object.keys(SORT_LABEL) as AgentSort[]).map((value) => (
        <option key={value} value={value}>
          Sort: {SORT_LABEL[value]}
        </option>
      ))}
    </Select>
  );

  return (
    <div className="space-y-5 sm:space-y-6">
      <PageHeader
        title="Agents"
        description={
          <>
            <span className="sm:hidden">What each agent is doing, and what needs you.</span>
            <span className="hidden sm:inline">
              What each agent is doing and what needs you. Open an agent to run it, change its definition or
              see its history.
            </span>{" "}
            <Link
              href={docRoute("guide/agents")}
              className="whitespace-nowrap font-medium text-foreground underline decoration-border-strong underline-offset-4 hover:decoration-foreground"
            >
              How agents work
            </Link>
          </>
        }
        actions={
          canWrite.allowed ? (
            <>
              <Button asChild className={HEADER_PRIMARY}>
                <Link href="/agents/new">
                  <Plus /> New agent
                </Link>
              </Button>
              <ImportMenu />
            </>
          ) : undefined
        }
      />

      <div className="space-y-3">
        <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
          <SearchField
            value={query}
            onChange={setQuery}
            placeholder="Name, description or harness"
            label="Filter agents"
          />
          <div className="flex gap-2 sm:ml-auto">
            {/* Six statuses do not fit a phone; a select keeps every one reachable. */}
            <Select
              aria-label="Agent status"
              value={params.status}
              onChange={(event) => update({ status: event.target.value as AgentStatusFilter })}
              className="min-w-0 flex-1 md:hidden"
            >
              {STATUSES.map((value) => {
                const count = statusCount(value);
                return (
                  <option key={value} value={value}>
                    {STATUS_LABEL[value]}
                    {count !== undefined ? ` (${count})` : ""}
                  </option>
                );
              })}
            </Select>
            <Button
              type="button"
              variant="outline"
              aria-expanded={filtersOpen}
              aria-controls="agent-filters"
              onClick={() => setFiltersOpen((open) => !open)}
              className="shrink-0"
            >
              <SlidersHorizontal /> <span className="max-sm:sr-only">Filters</span>
              {secondary ? (
                <Badge variant="info" className="tabular ml-0.5 px-1.5">
                  {secondary}
                </Badge>
              ) : null}
            </Button>
            {sortSelect("w-auto max-sm:hidden")}
          </div>
        </div>

        <Segmented
          label="Agent status"
          value={params.status}
          onChange={(status: AgentStatusFilter) => update({ status })}
          className="hidden md:inline-flex"
          options={STATUSES.map((value) => ({
            value,
            label: STATUS_LABEL[value],
            count: statusCount(value),
          }))}
        />

        {filtersOpen ? (
          <div
            id="agent-filters"
            className="flex flex-col gap-2 rounded-lg border bg-subtle p-2 sm:flex-row sm:flex-wrap sm:items-center"
          >
            {/* A phone has no room for the sort beside the status; it lives here instead. */}
            {sortSelect("sm:hidden")}
            <Select
              aria-label="Filter by team"
              value={params.team}
              onChange={(event) => update({ team: event.target.value })}
              className="sm:w-auto sm:min-w-44"
            >
              <option value="all">All teams</option>
              <option value="none">No team</option>
              {(teams.data ?? []).map((team) => (
                <option key={team.id} value={team.id}>
                  {team.name}
                </option>
              ))}
            </Select>
            <Select
              aria-label="Filter by access"
              value={params.access}
              onChange={(event) => update({ access: event.target.value })}
              className="sm:w-auto sm:min-w-44"
            >
              <option value="all">All access</option>
              {Object.entries(ACCESS_LABEL).map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </Select>
            {hasAnyFilter(live) ? (
              <Button type="button" variant="ghost" onClick={resetFilters} className="sm:ml-auto">
                <RotateCcw /> Reset filters
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>

      <BulkAccessDialog
        open={bulkOpen}
        onOpenChange={setBulkOpen}
        resource="agents"
        ids={selectedIds}
        onDone={() => {
          setSelected(new Set());
          void invalidateAgents();
        }}
      />

      {agents.isLoading ? (
        <ListSkeleton />
      ) : agents.isError && !agents.data ? (
        <Callout
          tone="danger"
          title="Agents could not be loaded"
          action={
            <Button size="sm" variant="outline" onClick={() => void agents.refetch()} loading={agents.isFetching}>
              Try again
            </Button>
          }
        >
          {errorMessage(agents.error)}
        </Callout>
      ) : visible.length ? (
        <>
          <ListCard
            columns={["Agent", "Status", "Last run", "Updated"]}
            accessColumn="Team & access"
            selectable={canSelect}
            selectAll={
              canSelect
                ? {
                    label: "Select all shown agents",
                    checked: allShownSelected,
                    indeterminate: selectedIds.length > 0 && !allShownSelected,
                    onChange: toggleAllShown,
                  }
                : undefined
            }
          >
            {visible.map((agent) => (
              <AgentRow
                key={agent.id}
                agent={agent}
                selected={selected.has(agent.id)}
                onSelect={
                  canSelect ? (checked) => setSelected((current) => toggleId(current, agent.id, checked)) : undefined
                }
                onRestore={canWrite.allowed ? (target) => restore.mutate(target.id) : undefined}
                onDelete={
                  canWrite.allowed
                    ? async (target) => {
                        if (await confirmAgentDelete(target)) hardDelete.mutate(target.id);
                      }
                    : undefined
                }
              />
            ))}
          </ListCard>
          <ListCount
            shown={visible.length}
            total={total}
            singular="agent"
            plural="agents"
            verb="shown"
            note={visible.length < total ? `Only the first ${visible.length} are loaded; narrow the filters to see the rest.` : undefined}
          />
          {/* At the end of the list, so it never pushes rows down; it stays in view while you scroll. */}
          {selectedIds.length && canSelect ? (
            <div className="sticky bottom-[calc(4.25rem+env(safe-area-inset-bottom))] z-20 lg:bottom-6">
              <BulkActionsBar
                className="shadow-overlay"
                resource="agents"
                selectedIds={selectedIds}
                allShownSelected={allShownSelected}
                onToggleAllShown={toggleAllShown}
                onChangeAccess={() => setBulkOpen(true)}
                archivedIds={selectedVisible.filter((agent) => agent.status === "archived").map((agent) => agent.id)}
                onSucceeded={(ids) => {
                  setSelected((current) => {
                    const next = new Set(current);
                    ids.forEach((id) => next.delete(id));
                    return next;
                  });
                  void invalidateAgents();
                }}
                onClear={() => setSelected(new Set())}
              />
            </div>
          ) : null}
        </>
      ) : noAgents ? (
        <EmptyState
          icon={<Bot />}
          title="No agents yet"
          description="Guided setup asks a few plain questions and drafts an agent for you. It is saved as a draft, so you can test it before activating it."
          action={
            canWrite.allowed ? (
              <div className="flex flex-wrap justify-center gap-2">
                <Button asChild>
                  <Link href="/agents/new">
                    <Plus /> New agent
                  </Link>
                </Button>
                <ImportMenu />
              </div>
            ) : canWrite.loading ? undefined : (
              <p className="text-[13px] text-muted-foreground">{canWrite.reason("create agents")}</p>
            )
          }
        />
      ) : (
        <EmptyState
          icon={<Bot />}
          title={query.trim() ? `No agents match “${query.trim()}”` : "No agents in this view"}
          description={emptyDescription(params, teamName)}
          action={
            hasAnyFilter(live) ? (
              <Button variant="outline" onClick={resetFilters}>
                <RotateCcw /> Reset filters
              </Button>
            ) : (
              <Button variant="outline" onClick={() => update({ status: "archived" })}>
                Show archived agents
              </Button>
            )
          }
        />
      )}
    </div>
  );
}

/** Names every filter in play, so it is clear which one hides the agents. */
function emptyDescription(params: AgentListParams, teamName: (id: string) => string): string {
  if (params.status === "attention" && describeFilters(params, teamName).length === 1) {
    return "No agent is waiting for an approval or has a failed last run.";
  }
  const parts = describeFilters(params, teamName);
  return parts.length
    ? `Filtered by ${parts.join(", ")}. Reset the filters to see every agent in use.`
    : "No agent is in use. Archived agents are under Archived in the status filter.";
}

/**
 * One Import button for both file kinds: an ORBIT export (any resource, checked before
 * it is applied) or a single OpenCode agent file.
 */
function ImportMenu() {
  const trigger = useRef<HTMLButtonElement>(null);
  return (
    <ImportPortableButton
      returnFocus={trigger}
      renderTrigger={(openPortable) => (
        <ImportOpenCodeButton
          kind="agent"
          renderTrigger={(pickOpenCode) => (
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button ref={trigger} variant="outline">
                  <FileUp /> Import <ChevronDown className="-mr-1 text-muted-foreground" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-72">
                <DropdownMenuItem onSelect={openPortable} className="items-start">
                  <FileCode2 className="mt-0.5" />
                  <span>
                    <span className="block font-medium">ORBIT file</span>
                    <span className="block text-xs text-muted-foreground">
                      YAML or JSON exported from ORBIT; checked before anything changes
                    </span>
                  </span>
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={pickOpenCode} className="items-start">
                  <FileUp className="mt-0.5" />
                  <span>
                    <span className="block font-medium">OpenCode agent</span>
                    <span className="block text-xs text-muted-foreground">
                      An agent .md file; saved as a draft agent
                    </span>
                  </span>
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          )}
        />
      )}
    />
  );
}
