"use client";

import { useEffect, useMemo } from "react";
import { useInfiniteQuery, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "./api";
import { isNoAccessError, isPermanentClientError, isSessionError, request, requestAll, unwrap } from "./http";
import { listAccessTeams } from "./access-teams";
import { listEnvMappings, workerProfileEnvMappings } from "./env-mappings";
import { listOutputs } from "./outputs";
import { fetchAllPages, LIST_PAGE } from "./all-pages";
import { queryKeys } from "./query-keys";
import { isTerminalStatus } from "./utils";
import type { CatalogTool, SuggestedRule } from "./worker-tools";
import type {
  AgentDetail,
  AgentPage,
  AgentVersionView,
  ConnectionView,
  ConnectorView,
  DashboardResponse,
  ExecutionEventRecord,
  ExecutionPage,
  ExecutionRecord,
  ExecutionView,
  MeResponse,
  MetaResponse,
  ProviderView,
  HarnessView,
  ApiTokenView,
  ApprovalWithExecution,
  WorkerView,
  Skill,
  SkillView,
  Trigger,
  WorkerProfile,
  WorkerLaunch,
  AgentTeam,
  TeamRun,
  TeamRunDetail,
  AuditLogPage,
  ToolPolicyView,
} from "./types";
import { AUDIT_PAGE_SIZE, auditNextCursor } from "./audit";
import { fetchEventPages, type EventPages } from "./execution-event-pages";
import {
  getAgentTeam,
  getTeamRun,
  listAgentTeams,
  listTeamQueue,
  listTeamRuns,
  listTeamRunsById,
  type TeamQueueItem,
} from "./teams";
import { workerLaunches } from "./launcher";
import {
  hasActiveRun,
  hasActiveRunOutsideHead,
  headOutrunsPages,
  mergeRunPages,
} from "./team-run-pages";

export { unwrap };

export { queryKeys } from "./query-keys";

export function useMeta() {
  return useQuery<MetaResponse>({
    queryKey: queryKeys.meta,
    queryFn: async () => unwrap(await api.GET("/api/v1/meta")),
    staleTime: 5 * 60_000,
  });
}

export interface LicenseOverview {
  license: {
    tier: string;
    customer?: string | null;
    plan?: string | null;
    features: string[];
    availableFeatures?: string[];
    limits: Record<string, number | null | undefined>;
    expiresAt?: string | null;
    graceEndsAt?: string | null;
    daysRemaining?: number | null;
    grace: boolean;
    valid: boolean;
    trial: boolean;
    error?: string | null;
  };
  /** Only returned to Owners and Admins. */
  usage?: { seats: number; agents: number; workers: number; executionsToday: number };
  warnings: string[];
}

export function useOutputs() {
  return useQuery({
    queryKey: ["outputs"],
    queryFn: listOutputs,
    staleTime: 30_000,
  });
}

export function useEnvMappings() {
  return useQuery({
    queryKey: ["env-mappings"],
    queryFn: listEnvMappings,
    staleTime: 30_000,
  });
}

export function useWorkerProfileEnvMappings(profileId?: string) {
  return useQuery({
    queryKey: ["worker-profile-env-mappings", profileId],
    queryFn: () => workerProfileEnvMappings(profileId as string),
    enabled: Boolean(profileId),
    staleTime: 30_000,
  });
}

/** The access teams this person may see, for filters, pickers and names. */
export function useAccessTeams(enabled = true) {
  return useQuery({
    queryKey: queryKeys.accessTeams,
    queryFn: listAccessTeams,
    staleTime: 60_000,
    enabled,
  });
}

/** The stored sign-in settings. Reading them needs `settings:write`. */
export function useOidcSettings(enabled = true) {
  return useQuery({
    queryKey: queryKeys.oidcSettings,
    queryFn: async () => unwrap(await api.GET("/api/v1/settings/oidc")),
    enabled,
    retry: (count, error) => !isPermanentClientError(error) && count < 2,
  });
}

export function useLicense() {
  return useQuery<LicenseOverview>({
    queryKey: ["license"],
    queryFn: () => request<LicenseOverview>("/api/v1/license"),
    staleTime: 60_000,
  });
}

export function useMe(enabled = true) {
  return useQuery<MeResponse>({
    queryKey: queryKeys.me,
    enabled,
    queryFn: async () => unwrap(await api.GET("/api/v1/me")),
    staleTime: 60_000,
    // 401 (session over) and 403 (no access) will not heal by retrying. Transient
    // failures (5xx, network) back off exponentially (TanStack default: 1 s, 2 s, 4 s)
    // before the shell shows a retry state.
    retry: (failureCount, error) =>
      !isSessionError(error) && !isNoAccessError(error) && failureCount < 3,
  });
}

export function useDashboardCounters(enabled = true) {
  return useQuery({
    enabled,
    queryKey: queryKeys.dashboardCounters,
    queryFn: async () => unwrap(await api.GET("/api/v1/dashboard/counters")),
    // The sidebar badge and the Overview banner for a waiting approval come from here;
    // the same pace as the approvals list, so they do not trail it.
    refetchInterval: 5_000,
  });
}

export function useDashboard() {
  const counters = useDashboardCounters().data;
  return useQuery<DashboardResponse>({
    queryKey: queryKeys.dashboard,
    queryFn: async () => unwrap(await api.GET("/api/v1/dashboard/summary")),
    // Every counter it shares with the sidebar shows the same number there and here.
    select: (data) => ({ ...data, summary: { ...data.summary, ...counters } }),
    refetchInterval: 15_000,
  });
}

export function useAgents(
  params: {
    status?: string;
    q?: string;
    limit?: number;
    cursor?: string;
  } = {},
  options?: { enabled?: boolean },
) {
  return useQuery<AgentPage>({
    queryKey: queryKeys.agents(params),
    enabled: options?.enabled ?? true,
    queryFn: async () =>
      unwrap(
        await api.GET("/api/v1/agents", {
          params: {
            query: {
              limit: params.limit,
              cursor: params.cursor,
              status: params.status,
              q: params.q,
            },
          },
        }),
      ),
    placeholderData: (previous) => previous,
  });
}

/** The agents of a query, page after page up to `pages`; `nextCursor` stays set when there are more. */
function fetchAgentPages(query: AgentListFilters, pages?: number): Promise<AgentPage> {
  return fetchAllPages(
    async (cursor) =>
      unwrap(await api.GET("/api/v1/agents", { params: { query: { ...query, limit: LIST_PAGE, cursor } } })),
    pages,
  );
}

/** The agents in use whose name, slug or description has `q`, read now. */
export async function findCurrentAgents(q: string): Promise<AgentPage["items"]> {
  return (await fetchAgentPages({ q, status: "current" }, 1)).items;
}

/**
 * Every agent, for views that choose from them or look one up. Bounded at 5,000, so a very
 * large registry cannot stall the page: `partialAgents` says when some are missing.
 */
export function useAllAgents(options: { status?: string; enabled?: boolean } = {}) {
  const { status, enabled = true } = options;
  return useQuery<AgentPage>({
    // Under the "agents" prefix, so every agent mutation refreshes it too.
    queryKey: queryKeys.agents(status ? { all: true, status } : { all: true }),
    enabled,
    queryFn: () => fetchAgentPages({ status }),
    placeholderData: (previous) => previous,
  });
}

type AgentListFilters = {
  q?: string;
  status?: string;
  team?: string;
  visibility?: string;
  attention?: boolean;
};

/**
 * The Agents list: the agents the API returns for these filters, each with its run
 * activity. It draws a row for each, so it stops at 1,000 and says so.
 */
export function useAgentList(filters: AgentListFilters) {
  return useQuery<AgentPage>({
    queryKey: queryKeys.agents({ list: true, ...filters }),
    queryFn: () => fetchAgentPages(filters, 2),
    // Keep the rows while a new search loads, so typing does not flash a skeleton.
    placeholderData: (previous) => previous,
    // Run activity changes on its own; keep "running now" roughly current.
    refetchInterval: 30_000,
  });
}

/** Five agents that wait for a person or whose last run failed, the waiting ones first. */
export function useAttentionAgents() {
  return useQuery({
    queryKey: queryKeys.agents({ overview: "attention" }),
    queryFn: async () =>
      unwrap(await api.GET("/api/v1/agents", { params: { query: { attention: true, status: "current", limit: 50 } } }))
        .items.sort((a, b) => Number(Boolean(b.activity?.awaitingApproval)) - Number(Boolean(a.activity?.awaitingApproval)))
        .slice(0, 5),
    refetchInterval: 30_000,
  });
}

/** How many agents match search, team and access in each status, plus "Needs attention". */
export function useAgentCounts(filters: Pick<AgentListFilters, "q" | "team" | "visibility">) {
  return useQuery({
    queryKey: queryKeys.agents({ counts: true, ...filters }),
    queryFn: async () => unwrap(await api.GET("/api/v1/agents/counts", { params: { query: filters } })),
    placeholderData: (previous) => previous,
    refetchInterval: 30_000,
  });
}

export function useAgent(id: string | undefined) {
  return useQuery<AgentDetail>({
    queryKey: queryKeys.agent(id ?? ""),
    queryFn: async () => unwrap(await api.GET("/api/v1/agents/{agent_id}", { params: { path: { agent_id: id! } } })),
    enabled: Boolean(id),
    refetchInterval: 20_000,
  });
}

export function useAgentVersions(id: string | undefined) {
  return useQuery<AgentVersionView[]>({
    queryKey: queryKeys.agentVersions(id ?? ""),
    queryFn: async () =>
      (
        unwrap(
          await api.GET("/api/v1/agents/{agent_id}/versions", {
            params: { path: { agent_id: id! }, query: { limit: 500 } },
          }),
        )
      ).items,
    enabled: Boolean(id),
  });
}

type ExecutionListParams = {
  status?: string;
  agentId?: string;
  limit?: number;
  cursor?: string;
  archived?: boolean;
  /** Text in the agent's name or the task. */
  q?: string;
  since?: string;
  /** Whether the run waits for a person. */
  waiting?: boolean;
};

type RunPage<T> = { items: T[]; nextCursor?: string | null; total: number };

/** A search reads the text of every run it covers, so it is not repeated at the pace of a list. */
const SEARCH_POLL_MS = 60_000;

async function fetchExecutions(params: ExecutionListParams): Promise<ExecutionPage> {
  return unwrap(
    await api.GET("/api/v1/executions", {
      params: {
        query: {
          limit: params.limit,
          cursor: params.cursor,
          status: params.status,
          agentId: params.agentId,
          archived: params.archived,
          q: params.q,
          since: params.since,
          waiting: params.waiting,
        },
      },
    }),
  );
}

export function useExecutions(params: ExecutionListParams = {}) {
  return useQuery<ExecutionPage>({
    queryKey: queryKeys.executions(params),
    queryFn: () => fetchExecutions(params),
    refetchInterval: 10_000,
    placeholderData: (previous) => previous,
  });
}

/**
 * A list of runs, newest first: the pages "Load older" added, with the newest page polled
 * and merged over them. Refetching the infinite query itself would request every loaded
 * page on each tick, so that happens only while a run on an older page is still going.
 */
function usePagedRuns<T extends { id: string; createdAt: string; status: string }>({
  pagesKey,
  headKey,
  fetchPage,
  searching,
  activeMs,
  idleMs,
}: {
  pagesKey: readonly unknown[];
  headKey: readonly unknown[];
  fetchPage: (cursor?: string) => Promise<RunPage<T>>;
  searching: boolean;
  /** How often the newest page is read while a run is active, and otherwise. */
  activeMs: number;
  idleMs: number;
}) {
  const queryClient = useQueryClient();
  const pages = useInfiniteQuery<RunPage<T>>({
    queryKey: pagesKey,
    queryFn: async ({ pageParam }) => {
      const cursor = typeof pageParam === "string" ? pageParam : undefined;
      const page = await fetchPage(cursor);
      // The first page doubles as the polled head, so mounting makes one request.
      if (!cursor) queryClient.setQueryData(headKey, page);
      return page;
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (lastPage) => lastPage.nextCursor ?? undefined,
    // The list of the last filter stays on screen while the new one loads.
    placeholderData: (previous) => previous,
    refetchInterval: (query) =>
      hasActiveRunOutsideHead(queryClient.getQueryData<RunPage<T>>(headKey), query.state.data?.pages ?? [])
        ? searching
          ? SEARCH_POLL_MS
          : 30_000
        : false,
  });
  // Not `isSuccess`: a failed "Load older" is an error of the query, but the rows are still there.
  const settled = pages.data !== undefined && !pages.isPlaceholderData;
  const head = useQuery<RunPage<T>>({
    queryKey: headKey,
    queryFn: () => fetchPage(),
    enabled: settled,
    staleTime: 2_000,
    refetchInterval: (query) => {
      if (searching) return SEARCH_POLL_MS;
      return hasActiveRun(mergeRunPages(query.state.data, pages.data?.pages ?? [])) ? activeMs : idleMs;
    },
  });

  const loaded = pages.data?.pages;
  const outrun = settled && headOutrunsPages(head.data, loaded ?? []);
  const { refetch } = pages;
  useEffect(() => {
    if (outrun) void refetch();
  }, [outrun, refetch]);

  const items = useMemo(() => mergeRunPages(head.data, loaded ?? []), [head.data, loaded]);
  return {
    items,
    total: head.data?.total ?? loaded?.[0]?.total ?? 0,
    // A newest page that is the whole list means there is nothing older to load.
    hasNextPage: settled && !(head.data && !head.data.nextCursor) && pages.hasNextPage,
    isLoading: pages.isLoading,
    /** The list did not load at all. */
    isLoadingError: pages.isLoadingError,
    /** The rows are there, but reading them again failed. */
    isRefetchError: pages.isRefetchError || head.isRefetchError,
    error: pages.error ?? head.error,
    /** "Load older" failed. */
    nextPageError: pages.isFetchNextPageError ? pages.error : null,
    isFetchingNextPage: pages.isFetchingNextPage,
    fetchNextPage: pages.fetchNextPage,
    isFetching: pages.isFetching,
    refetch,
  };
}

/** Executions, newest first, with the older pages that were asked for. */
export function usePagedExecutions(params: Omit<ExecutionListParams, "cursor">) {
  return usePagedRuns<ExecutionRecord>({
    pagesKey: queryKeys.executions({ ...params, paged: "pages" }),
    headKey: queryKeys.executions({ ...params, paged: "head" }),
    fetchPage: (cursor) => fetchExecutions({ ...params, cursor }),
    searching: Boolean(params.q),
    activeMs: 10_000,
    idleMs: 10_000,
  });
}

export function useExecution(id: string | undefined) {
  return useQuery<ExecutionView>({
    queryKey: queryKeys.execution(id ?? ""),
    queryFn: async () =>
      unwrap(await api.GET("/api/v1/executions/{execution_id}", { params: { path: { execution_id: id! } } })),
    enabled: Boolean(id),
    // Some status changes (picked up, cancel requested) arrive without an event on the
    // stream, so keep polling while the run is still going.
    refetchInterval: (query) =>
      query.state.data && !isTerminalStatus(query.state.data.status) ? 5_000 : false,
  });
}

/** Every event of a run, read page by page; `complete` is false if reading stopped early. */
export function useExecutionEvents(id: string | undefined, options?: { enabled?: boolean }) {
  return useQuery<EventPages<ExecutionEventRecord>>({
    queryKey: queryKeys.executionEvents(id ?? ""),
    queryFn: () =>
      fetchEventPages(async (afterSeq, limit) =>
        unwrap(
          await api.GET("/api/v1/executions/{execution_id}/events", {
            params: {
              path: { execution_id: id! },
              query: { afterSeq, limit },
            },
          }),
        ),
      ),
    enabled: Boolean(id) && (options?.enabled ?? true),
  });
}

/**
 * The organization's default harness, used when an agent has none of its own.
 * `known` is false while loading or when the caller may not read the setting.
 */
export function useDefaultHarness() {
  const query = useQuery({
    queryKey: ["harness-settings"],
    queryFn: () => request<{ defaultHarness?: string | null }>("/api/v1/settings/harness"),
    staleTime: 60_000,
    retry: false,
  });
  return { defaultHarness: query.data?.defaultHarness ?? null, known: query.isSuccess };
}

/** The tools a worker profile can add, with what this installation allows. */
export function useWorkerToolCatalog() {
  return useQuery<CatalogTool[]>({
    queryKey: queryKeys.workerTools,
    queryFn: async () => (unwrap(await api.GET("/api/v1/worker-tools"))).items as CatalogTool[],
    staleTime: 5 * 60_000,
  });
}

/** Every tool policy the caller can see (needs settings:read). */
export function useToolPolicies(enabled = true) {
  return useQuery<ToolPolicyView[]>({
    queryKey: queryKeys.toolPolicies,
    enabled,
    queryFn: async () => {
      const items: ToolPolicyView[] = [];
      let cursor: string | undefined;
      for (let page = 0; page < 20; page += 1) {
        const query = new URLSearchParams({ limit: "100", ...(cursor ? { cursor } : {}) });
        const body = await request<{ items: ToolPolicyView[]; nextCursor?: string | null }>(
          `/api/v1/tool-policies?${query}`,
        );
        items.push(...body.items);
        if (!body.nextCursor) break;
        cursor = body.nextCursor;
      }
      return items;
    },
    staleTime: 30_000,
  });
}

/** Create suggested approval rules one by one; returns the names of those created. */
export async function createSuggestedRules(rules: readonly SuggestedRule[]): Promise<string[]> {
  const created: string[] = [];
  for (const rule of rules) {
    unwrap(await api.POST("/api/v1/tool-policies", { body: rule.body }));
    created.push(rule.name);
  }
  return created;
}

export function useHarnesses() {
  return useQuery<HarnessView[]>({
    queryKey: queryKeys.harnesses,
    queryFn: async () =>
      (unwrap(await api.GET("/api/v1/harnesses", { params: { query: { limit: 500 } } }))).items,
    staleTime: 60_000,
  });
}

// Views look an item up in the lists below, so each is read to its end.

export async function fetchProviders(): Promise<ProviderView[]> {
  const page = await fetchAllPages(async (cursor) =>
    unwrap(await api.GET("/api/v1/providers", { params: { query: { limit: LIST_PAGE, cursor } } })),
  );
  return page.items;
}

export function useProviders() {
  return useQuery<ProviderView[]>({ queryKey: queryKeys.providers, queryFn: fetchProviders });
}

export function useConnectors() {
  return useQuery<ConnectorView[]>({
    queryKey: queryKeys.connectors,
    queryFn: async () =>
      (unwrap(await api.GET("/api/v1/connectors", { params: { query: { limit: 500 } } }))).items,
    staleTime: 5 * 60_000,
  });
}

export async function fetchConnections(): Promise<ConnectionView[]> {
  const page = await fetchAllPages(async (cursor) =>
    unwrap(await api.GET("/api/v1/connections", { params: { query: { limit: LIST_PAGE, cursor } } })),
  );
  return page.items;
}

export function useConnections() {
  return useQuery<ConnectionView[]>({ queryKey: queryKeys.connections, queryFn: fetchConnections });
}

export function useApiTokens() {
  return useQuery<ApiTokenView[]>({
    queryKey: queryKeys.tokens,
    queryFn: async () =>
      (unwrap(await api.GET("/api/v1/api-tokens", { params: { query: { limit: 500 } } }))).items,
  });
}

export function useWorkers({ refetchInterval = 10_000, enabled = true }: { refetchInterval?: number; enabled?: boolean } = {}) {
  return useQuery<WorkerView[]>({
    enabled,
    queryKey: queryKeys.workers,
    queryFn: async () =>
      (unwrap(await api.GET("/api/v1/workers", { params: { query: { limit: 500 } } }))).items,
    refetchInterval,
  });
}

export async function fetchSkills(): Promise<Skill[]> {
  const page = await fetchAllPages(async (cursor) =>
    unwrap(await api.GET("/api/v1/skills", { params: { query: { limit: LIST_PAGE, cursor } } })),
  );
  return page.items;
}

export function useSkills() {
  return useQuery<Skill[]>({ queryKey: queryKeys.skills, queryFn: fetchSkills });
}

export function useSkill(id: string | undefined) {
  // The detail also says whether this person may change or use the skill.
  return useQuery<SkillView>({
    queryKey: queryKeys.skill(id ?? ""),
    queryFn: async () => unwrap(await api.GET("/api/v1/skills/{skill_id}", { params: { path: { skill_id: id! } } })),
    enabled: Boolean(id),
  });
}

export function useWorkerProfiles() {
  return useQuery<WorkerProfile[]>({
    queryKey: queryKeys.workerProfiles,
    queryFn: () => requestAll<WorkerProfile>("/api/v1/worker-profiles"),
  });
}

/** Every schedule and other trigger this person can see. */
export function useTriggers() {
  return useQuery<Trigger[]>({
    queryKey: queryKeys.triggers,
    queryFn: async () => unwrap(await api.GET("/api/v1/triggers", { params: { query: { limit: 500 } } })).items,
    refetchInterval: 30_000,
  });
}

export function useAgentTeams() {
  return useQuery<AgentTeam[]>({
    queryKey: queryKeys.agentTeams,
    queryFn: listAgentTeams,
  });
}

export function useAgentTeam(teamId: string) {
  return useQuery<AgentTeam>({
    queryKey: queryKeys.agentTeam(teamId),
    queryFn: () => getAgentTeam(teamId),
    enabled: Boolean(teamId),
  });
}

/** The team's work queue; polls while anything is pending or running. */
export function useTeamQueue(teamId: string) {
  return useQuery<TeamQueueItem[]>({
    queryKey: queryKeys.teamQueue(teamId),
    queryFn: () => listTeamQueue(teamId),
    enabled: Boolean(teamId),
    refetchInterval: (query) =>
      query.state.data?.some((item) => item.status === "pending" || item.status === "running") ? 4_000 : false,
  });
}

/** One run and its steps; polls until the run is finished. */
export function useTeamRun(runId: string) {
  return useQuery<TeamRunDetail>({
    queryKey: queryKeys.teamRun(runId),
    queryFn: () => getTeamRun(runId),
    enabled: Boolean(runId),
    // A finished run keeps refreshing while its delivery result is still being decided.
    refetchInterval: (query) => {
      // Gone, or not for this person: asking again gives the same answer.
      if (isPermanentClientError(query.state.error)) return false;
      const run = query.state.data?.run;
      // Under two seconds, so a step that waits for a person shows while it is news (#989).
      if (!run || !isTerminalStatus(run.status)) return 1_500;
      return run.delivery?.result === "pending" ? 5_000 : false;
    },
  });
}

/**
 * The team runs that these executions are steps of, for the name and status of each group.
 * Nothing is asked when none is a step, and nothing again once those runs and their steps are
 * finished: another team run on the page changes the key.
 */
export function useTeamRunsOf(executions: readonly ExecutionRecord[]) {
  const active = executions.some((execution) => execution.teamRunId && !isTerminalStatus(execution.status));
  const ids = [...new Set(executions.flatMap((execution) => execution.teamRunId ?? []))].sort();
  return useQuery<TeamRun[]>({
    queryKey: [...queryKeys.teamRuns, "of-executions", ids],
    queryFn: () => listTeamRunsById(ids),
    enabled: ids.length > 0,
    placeholderData: (previous) => previous,
    refetchInterval: (query) =>
      active || query.state.data?.some((run) => !isTerminalStatus(run.status)) ? 10_000 : false,
  });
}

/**
 * Team runs, newest first, with the older pages that were asked for. Pass `teamId` for one
 * team's runs: the server filters, so a busy organization cannot push them out of the page.
 */
export function usePagedTeamRuns(
  options: { archived?: boolean; teamId?: string; q?: string; limit?: number } = {},
) {
  const { archived, teamId, q, limit } = options;
  const scope = [archived ?? "all", teamId ?? "any", q ?? "", limit ?? 100] as const;
  return usePagedRuns<TeamRun>({
    pagesKey: [...queryKeys.teamRuns, "page", ...scope],
    headKey: [...queryKeys.teamRuns, "page-head", ...scope],
    fetchPage: (cursor) => listTeamRuns({ archived, teamId, q, limit, cursor }),
    searching: Boolean(q),
    activeMs: 3_000,
    idleMs: 15_000,
  });
}

/** The harness auth secret names the installer allows, and the ones already bound to a profile. */
export function useWorkerAuthSecrets() {
  return useQuery({
    queryKey: queryKeys.workerAuthSecrets,
    queryFn: async () => unwrap(await api.GET("/api/v1/worker-profiles/auth-secrets")),
    staleTime: 60_000,
  });
}

export function useWorkerLaunches(includeInactive = false) {
  return useQuery<WorkerLaunch[]>({
    queryKey: [...queryKeys.workerLaunches, includeInactive ? "all" : "active"],
    queryFn: () => workerLaunches(includeInactive),
    refetchInterval: 5_000,
  });
}

/** The most approvals one request returns (the API clamps `limit` to this). */
export const APPROVALS_PAGE_LIMIT = 200;

export function useApprovals(
  status?: string,
  options: {
    refetchInterval?: number | false;
    enabled?: boolean;
    executionId?: string;
    limit?: number;
  } = {},
) {
  const { executionId } = options;
  const limit = options.limit ?? 100;
  return useQuery<ApprovalWithExecution[]>({
    // Under the same prefix as the plain list, so a decision refreshes both.
    queryKey: executionId
      ? [...queryKeys.approvals(status), executionId]
      : queryKeys.approvals(status),
    enabled: options.enabled ?? true,
    queryFn: async () =>
      (
        unwrap(
          await api.GET("/api/v1/approvals", {
            params: { query: { status, executionId, limit } },
          }),
        )
      ).items,
    refetchInterval: options.refetchInterval ?? 5_000,
  });
}

/** Audit log pages, newest first; `fetchNextPage` loads older entries. */
export function useAuditLogs(filter: { area?: string; actor?: string; since?: string } = {}) {
  const area = filter.area || undefined;
  const actor = filter.actor || undefined;
  const since = filter.since;
  return useInfiniteQuery({
    queryKey: ["audit-logs", area ?? "all", actor ?? "", since ?? ""] as const,
    initialPageParam: undefined as number | undefined,
    queryFn: async ({ pageParam }): Promise<AuditLogPage> =>
      unwrap(
        await api.GET("/api/v1/audit-logs", {
          params: { query: { limit: AUDIT_PAGE_SIZE, before_id: pageParam, area, actor, since } },
        }),
      ),
    getNextPageParam: (last) => auditNextCursor(last),
  });
}
