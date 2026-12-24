"use client";

export const dynamic = "force-dynamic";

import { Suspense, useEffect, useMemo, useRef, useState } from "react";
import Link from "next/link";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { Activity, CalendarClock, ChevronDown, ChevronRight, Play, Workflow } from "lucide-react";

import { useCan } from "@/components/role-gate";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { Card } from "@/components/ui/card";
import { EmptyState } from "@/components/ui/empty-state";
import { PageHeader } from "@/components/ui/page-header";
import { SearchField } from "@/components/ui/resource-list";
import { Segmented } from "@/components/ui/segmented";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { ExecutionListHeader, ExecutionRow } from "@/components/executions/execution-row";
import { ExecutionStatusBadge } from "@/components/ui/status-badge";
import { partialAgents } from "@/lib/agent-list";
import { APPROVALS_PAGE_LIMIT, useAgentTeams, useAllAgents, useApprovals, usePagedExecutions, useTeamRunsOf } from "@/lib/queries";
import { PERIODS, periodParam, periodSince, runFilter, runFilterOptions } from "@/lib/run-filters";
import { plural } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

type ArchiveFilter = "active" | "archived" | "all";

export default function ExecutionsPage() {
  // useSearchParams needs a Suspense boundary so the page can still prerender.
  return (
    <Suspense fallback={<ListSkeleton />}>
      <Executions />
    </Suspense>
  );
}

function ListSkeleton() {
  return (
    <Card className="overflow-hidden">
      {Array.from({ length: 6 }).map((_, index) => (
        <div key={index} className="border-b px-5 py-3.5 last:border-b-0">
          <Skeleton className="h-9" />
        </div>
      ))}
    </Card>
  );
}

function Executions() {
  const router = useRouter();
  const pathname = usePathname();
  const searchParams = useSearchParams();

  // Filters live in the URL so a filtered view can be linked, bookmarked and
  // survives the back button after opening an execution.
  const group = runFilter(searchParams.get("status"));
  const status = group.value;
  const period = periodParam(searchParams.get("period"));
  // Fixed while the period is chosen, so the pages of one list belong together.
  const since = useMemo(() => periodSince(period), [period]);
  const q = searchParams.get("q") ?? "";
  const [search, setSearch] = useState(q);
  const archiveParam = searchParams.get("view");
  const archived: ArchiveFilter =
    archiveParam === "archived" || archiveParam === "all" ? archiveParam : "active";
  const agentId = searchParams.get("agent") ?? "";
  const canStartWork = useCan("executions:create");
  // A worker keeps a run "running" while it waits for a person, so the status does not say
  // it. Each run says it itself (`waitingForApproval`), to every role. A role that decides
  // approvals also reads the open requests, for the count and the way to Approvals.
  const canDecide = useCan("approvals:decide");
  const openApprovals = useApprovals("pending", {
    enabled: canDecide.allowed,
    refetchInterval: 15_000,
    // The same request the Approvals page makes, so the two share one cached list.
    limit: APPROVALS_PAGE_LIMIT,
  });
  const waitingIds = useMemo(
    () => new Set((openApprovals.data ?? []).map((approval) => approval.executionId)),
    [openApprovals.data],
  );
  const agents = useAllAgents();
  const agentOptions = useMemo(() => {
    const items = (agents.data?.items ?? [])
      .map((agent) => ({ id: agent.id, name: agent.name }))
      .sort((a, b) => a.name.localeCompare(b.name));
    // A linked agent that is not in the list (archived, or still loading) stays selectable.
    if (agentId && !items.some((item) => item.id === agentId)) {
      items.unshift({ id: agentId, name: agents.isLoading ? "Loading agent" : "Another agent" });
    }
    return items;
  }, [agents.data, agents.isLoading, agentId]);

  function setParam(key: string, value: string, fallback: string) {
    const next = new URLSearchParams(searchParams.toString());
    if (value === fallback) next.delete(key);
    else next.set(key, value);
    const query = next.toString();
    router.replace(query ? `${pathname}?${query}` : pathname, { scroll: false });
  }

  // The server does the filtering; avoid a request for every keystroke.
  const pushSearch = useRef(setParam);
  pushSearch.current = setParam;
  useEffect(() => {
    if (search.trim() === q) return;
    const timer = window.setTimeout(() => pushSearch.current("q", search.trim(), ""), 250);
    return () => window.clearTimeout(timer);
  }, [search, q]);

  function clearFilters() {
    setSearch("");
    router.replace(pathname, { scroll: false });
  }

  const paged = usePagedExecutions({
    ...group.query,
    q: q || undefined,
    since,
    limit: 50,
    agentId: agentId || undefined,
    archived: archived === "all" ? undefined : archived === "archived",
  });

  const [collapsedGroups, setCollapsedGroups] = useState<Set<string>>(() => new Set());
  const [expandedSchedules, setExpandedSchedules] = useState<Set<string>>(() => new Set());

  const groups = useMemo(() => {
    const grouped = new Map<
      string,
      { kind: "team" | "schedule" | "standalone"; items: typeof paged.items }
    >();
    for (const execution of paged.items) {
      const teamRunId = execution.teamRunId;
      const scheduled = execution.triggerSource === "schedule";
      const key = teamRunId
        ? `team:${teamRunId}`
        : scheduled
          ? `schedule:${execution.triggerId ?? execution.agentId}`
          : `execution:${execution.id}`;
      const kind = teamRunId ? "team" : scheduled ? "schedule" : "standalone";
      const current = grouped.get(key);
      if (current) current.items.push(execution);
      else grouped.set(key, { kind, items: [execution] });
    }
    return Array.from(grouped.entries());
  }, [paged.items]);

  function isGroupOpen(key: string, kind: "team" | "schedule" | "standalone") {
    if (kind === "schedule") return expandedSchedules.has(key);
    return !collapsedGroups.has(key);
  }

  function toggleGroup(key: string, kind: "team" | "schedule" | "standalone") {
    if (kind === "schedule") {
      setExpandedSchedules((current) => {
        const next = new Set(current);
        if (next.has(key)) next.delete(key);
        else next.add(key);
        return next;
      });
      return;
    }
    setCollapsedGroups((current) => {
      const next = new Set(current);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  // Team-run groups are named after their team and task, not a run id (#456). The runs
  // list covers the recent runs; an older group falls back to the id.
  const teamRuns = useTeamRunsOf(paged.items);
  const teams = useAgentTeams();
  const teamRunInfo = useMemo(() => {
    const teamNames = new Map((teams.data ?? []).map((team) => [team.id, team.name]));
    return new Map(
      (teamRuns.data ?? []).map((run) => [
        run.id,
        {
          team: teamNames.get(run.teamId) ?? null,
          task: String((run.input as { task?: unknown } | null)?.task ?? ""),
          status: run.status,
        },
      ]),
    );
  }, [teamRuns.data, teams.data]);

  const filtered = status !== "all" || archived !== "active" || Boolean(agentId || q || period);
  const shown = paged.items.length;
  const total = paged.total;

  return (
    <div className="space-y-6">
      <PageHeader
        title="Executions"
        description="Every time an agent ran: what it was asked, what happened, and what it returned."
        actions={
          canStartWork.allowed ? (
            <Button asChild className="lg:hidden">
              <Link href="/work">
                <Play /> Start work
              </Link>
            </Button>
          ) : undefined
        }
      />

      {/* The status filter has a row of its own and wraps, so no option is ever cut off. */}
      <div className="flex flex-col gap-3">
        <Segmented
          label="Execution status"
          className="flex-wrap self-start"
          value={status}
          onChange={(value) => setParam("status", value, "all")}
          options={runFilterOptions(status).map(({ value, label }) => ({ value, label }))}
        />
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <div className="w-full sm:w-72">
            <SearchField value={search} onChange={setSearch} placeholder="Task, agent, target or run ID" label="Filter executions by text" />
          </div>
          <label className="flex min-w-0 items-center gap-2 text-[13px] text-muted-foreground">
            Agent
            <Select
              className="w-auto max-w-[14rem]"
              value={agentId}
              onChange={(event) => setParam("agent", event.target.value, "")}
            >
              <option value="">All agents</option>
              {agentOptions.map((agent) => (
                <option key={agent.id} value={agent.id}>
                  {agent.name}
                </option>
              ))}
              {partialAgents(agents.data) ? <option disabled>{partialAgents(agents.data)}</option> : null}
            </Select>
          </label>
          <label className="flex shrink-0 items-center gap-2 text-[13px] text-muted-foreground">
            Period
            <Select className="w-auto" value={period} onChange={(event) => setParam("period", event.target.value, "")}>
              {PERIODS.map((item) => (
                <option key={item.value} value={item.value}>
                  {item.label}
                </option>
              ))}
            </Select>
          </label>
          <label className="flex shrink-0 items-center gap-2 text-[13px] text-muted-foreground">
            Show
            <Select
              className="w-auto"
              value={archived}
              onChange={(event) => setParam("view", event.target.value, "active")}
            >
              <option value="active">Current</option>
              <option value="archived">Archived</option>
              <option value="all">Current and archived</option>
            </Select>
          </label>
        </div>
      </div>

      <StaleNotice what="This list" query={paged} />
      {paged.isLoading ? (
        <ListSkeleton />
      ) : paged.isLoadingError ? (
        <LoadError title="Executions could not be loaded" query={paged} />
      ) : shown ? (
        <>
          <Card className="overflow-hidden">
            <ExecutionListHeader />
            {groups.map(([key, group]) => {
              if (group.kind === "standalone" || (group.kind === "schedule" && group.items.length === 1)) {
                return group.items.map((execution) => (
                  <ExecutionRow key={execution.id} execution={execution} waitingForApproval={waitingIds.has(execution.id)} />
                ));
              }
              const open = isGroupOpen(key, group.kind);
              const latest = group.items[0];
              const runId = key.slice("team:".length);
              const info = group.kind === "team" ? teamRunInfo.get(runId) : undefined;
              const countText = plural(group.items.length, group.kind === "team" ? "step" : "run");
              return (
                <div key={key} className="border-b last:border-b-0">
                  {/* The link to the team run is beside the fold button, not inside it. */}
                  <div className="relative flex min-h-11 items-center gap-2 border-b bg-subtle px-4 text-[13px] hover:bg-muted sm:px-5">
                    <button
                      type="button"
                      onClick={() => toggleGroup(key, group.kind)}
                      aria-expanded={open}
                      aria-label={`${group.kind === "team" ? `Steps of ${info?.team ?? "the agent team run"}` : `Scheduled runs of ${latest.agentName}`}, ${countText}`}
                      className="flex h-6 w-6 shrink-0 items-center justify-center rounded text-muted-foreground after:absolute after:inset-0 focus-visible:outline-none focus-visible:after:outline focus-visible:after:outline-2 focus-visible:after:-outline-offset-2 focus-visible:after:outline-ring"
                    >
                      {open ? <ChevronDown className="h-4 w-4" /> : <ChevronRight className="h-4 w-4" />}
                    </button>
                    {group.kind === "team" ? (
                      <>
                        <Workflow className="h-4 w-4 shrink-0 text-muted-foreground" />
                        <Link
                          href={`/agent-teams/runs/${runId}`}
                          className="relative z-10 inline-flex min-h-8 max-w-[60%] shrink-0 items-center font-medium text-primary underline-offset-4 hover:underline"
                        >
                          <span className="truncate">{info?.team ?? "Agent team run"}</span>
                        </Link>
                        {info?.task ? (
                          <span className="min-w-0 truncate text-muted-foreground">{info.task}</span>
                        ) : (
                          <span className="font-mono text-xs text-muted-foreground">{runId.slice(0, 8)}</span>
                        )}
                        {info ? <ExecutionStatusBadge status={info.status} hideLabel className="h-4 w-4 shrink-0" /> : null}
                      </>
                    ) : (
                      <>
                        <CalendarClock className="h-4 w-4 shrink-0 text-muted-foreground" />
                        <span className="shrink-0 font-medium">Scheduled runs</span>
                        <span className="min-w-0 truncate text-muted-foreground">{latest.agentName}</span>
                        <ExecutionStatusBadge status={latest.status} hideLabel className="h-4 w-4 shrink-0" />
                      </>
                    )}
                    <span aria-hidden className="ml-auto shrink-0 text-muted-foreground">
                      {countText}
                    </span>
                  </div>
                  {open
                    ? group.items.map((execution) => (
                        <ExecutionRow key={execution.id} execution={execution} waitingForApproval={waitingIds.has(execution.id)} />
                      ))
                    : null}
                </div>
              );
            })}
          </Card>
          <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
            <p className="tabular text-[13px] text-muted-foreground" role="status">
              {paged.hasNextPage
                ? `Showing the latest ${shown} of ${total}.`
                : `${plural(total, "execution")}.`}
            </p>
            {paged.hasNextPage ? (
              <Button
                variant="outline"
                size="sm"
                onClick={() => void paged.fetchNextPage()}
                loading={paged.isFetchingNextPage}
              >
                Load older
              </Button>
            ) : null}
          </div>
          {paged.nextPageError ? (
            <Callout tone="danger" title="Older executions could not be loaded">
              {errorMessage(paged.nextPageError)}
            </Callout>
          ) : null}
        </>
      ) : (
        <EmptyState
          icon={<Activity />}
          title={filtered ? "No executions match these filters" : "No executions yet"}
          description={
            filtered
              ? "Try another status, period or word, or clear the filters."
              : canStartWork.allowed || canStartWork.loading
                ? "Start work with an agent or add a trigger. Each execution appears here with a live timeline."
                : "Each execution appears here with a live timeline."
          }
          action={
            filtered ? (
              <Button variant="outline" onClick={clearFilters}>
                Clear filters
              </Button>
            ) : canStartWork.allowed ? (
              <Button asChild>
                <Link href="/work">
                  <Play /> Start work
                </Link>
              </Button>
            ) : canStartWork.loading ? undefined : (
              <p className="text-[13px] text-muted-foreground">{canStartWork.reason("start work")}</p>
            )
          }
        />
      )}
    </div>
  );
}
