"use client";

import { Fragment, Suspense, useEffect, useMemo, useState, type ReactNode } from "react";
import Link from "next/link";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowUpRight, Cable, CircleHelp, Eye, PencilLine, Plus, RotateCcw, SlidersHorizontal, Webhook } from "lucide-react";

import { useCan } from "@/components/role-gate";
import { BulkAccessDialog } from "@/components/bulk-access-dialog";
import { ImportPortableButton } from "@/components/import-portable-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Disclosure } from "@/components/ui/disclosure";
import { EmptyState } from "@/components/ui/empty-state";
import { HEADER_PRIMARY, PageHeader } from "@/components/ui/page-header";
import {
  CellLabel,
  ListCard,
  ListCount,
  ListRow,
  ListSkeleton,
  ListToolbar,
  ROW_LINK,
  SearchField,
  SelectionBar,
  toggleId,
  toggleShown,
} from "@/components/ui/resource-list";
import { ResourceAccess } from "@/components/ui/resource-access";
import { Section } from "@/components/ui/section";
import { Segmented } from "@/components/ui/segmented";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Status } from "@/components/ui/status";
import { listAccessTeams } from "@/lib/access-teams";
import {
  ACCESS_LABEL,
  connectionHealth,
  DEFAULT_PARAMS,
  EFFECT_NAME,
  EFFECT_ORDER,
  hasAnyFilter,
  listConnections,
  readParams,
  secondaryFilterCount,
  SORT_LABEL,
  STATUS_LABEL,
  tallyEffects,
  tallySummary,
  writeParams,
  type ConnectionListParams,
  type ConnectionSort,
  type EffectGroup,
  type StatusFilter,
} from "@/lib/connection-list";
import { connectionUsageSummary, useConnectionUsage, type ConnectionUsers } from "@/lib/connection-usage";
import { connectionStatus, type Capability } from "@/lib/connections";
import { docRoute } from "@/lib/docs";
import { capabilityLabel, humanizeIdentifier } from "@/lib/presentation";
import { queryKeys, useConnections, useConnectors } from "@/lib/queries";
import type { ConnectionView, ConnectorView } from "@/lib/types";
import { relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

const IN_ROW_LINK =
  "relative z-10 rounded-sm underline-offset-4 hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring";

const EFFECT_BADGE: Record<EffectGroup, { variant: "warning" | "secondary" | "outline"; icon: ReactNode }> = {
  external: { variant: "warning", icon: <ArrowUpRight className="h-3 w-3" aria-hidden /> },
  write: { variant: "warning", icon: <PencilLine className="h-3 w-3" aria-hidden /> },
  read: { variant: "secondary", icon: <Eye className="h-3 w-3" aria-hidden /> },
  unknown: { variant: "outline", icon: <CircleHelp className="h-3 w-3" aria-hidden /> },
};

function authLabel(method: string) {
  return method === "none" ? "No credential needed" : humanizeIdentifier(method);
}

export default function ConnectionsPage() {
  // useSearchParams needs a Suspense boundary so the page can still prerender.
  return (
    <Suspense fallback={<ListSkeleton />}>
      <Connections />
    </Suspense>
  );
}

function Connections() {
  const router = useRouter();
  const pathname = usePathname();
  const searchParams = useSearchParams();
  const params = useMemo(() => readParams(searchParams), [searchParams]);
  const queryClient = useQueryClient();
  // Adding and importing connections is for roles that manage connections. Changing
  // access in bulk is for roles that can change settings.
  const canWrite = useCan("connections:write");
  const canShare = useCan("settings:write");

  const connections = useConnections();
  const connectors = useConnectors();
  const usage = useConnectionUsage();
  const accessTeams = useQuery({ queryKey: ["access-teams"], queryFn: listAccessTeams, staleTime: 60_000 });

  // The search box answers each keystroke; the URL follows shortly after.
  const [query, setQuery] = useState(params.q);
  const [filtersOpen, setFiltersOpen] = useState(() => secondaryFilterCount(params) > 0);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [bulkOpen, setBulkOpen] = useState(false);

  function navigate(next: ConnectionListParams) {
    const search = writeParams(next);
    router.replace(search ? `${pathname}?${search}` : pathname, { scroll: false });
  }
  function update(change: Partial<ConnectionListParams>) {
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

  // The effect of every capability, so allowed scopes can be counted by what they can do.
  const effectBySlug = useMemo(() => {
    const map = new Map<string, Map<string, string>>();
    for (const connector of connectors.data ?? []) {
      const caps = (connector.capabilities ?? []) as Capability[];
      map.set(connector.slug, new Map(caps.map((cap) => [cap.id, cap.effect])));
    }
    return map;
  }, [connectors.data]);
  // Capability names as the connector manifests give them; the shared labels until they load.
  const scopeLabel = useMemo(() => {
    const names = new Map<string, string>();
    for (const connector of connectors.data ?? []) {
      for (const cap of (connector.capabilities ?? []) as Capability[]) {
        if (cap.name && !names.has(cap.id)) names.set(cap.id, cap.name);
      }
    }
    return (scope: string) => names.get(scope) ?? capabilityLabel(scope);
  }, [connectors.data]);

  const live = { ...params, q: query };
  const all = useMemo(() => connections.data ?? [], [connections.data]);
  const { visible, counts } = useMemo(
    () => listConnections(all, live, scopeLabel),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `live` is rebuilt from these each render
    [all, scopeLabel, query, params.status, params.team, params.access, params.sort],
  );
  const perConnector = useMemo(() => {
    const result = new Map<string, number>();
    for (const connection of all) result.set(connection.connectorSlug, (result.get(connection.connectorSlug) ?? 0) + 1);
    return result;
  }, [all]);

  // Bulk access only touches rows on screen: a selection made under another filter must
  // not change unseen.
  const selectedIds = useMemo(
    () => visible.filter((connection) => selected.has(connection.id)).map((connection) => connection.id),
    [visible, selected],
  );
  const allShownSelected = visible.length > 0 && selectedIds.length === visible.length;
  const toggleAllShown = (checked: boolean) =>
    setSelected((current) => toggleShown(current, visible.map((connection) => connection.id), checked));

  /** "1 act outside ORBIT · 2 read only"; null until the catalogue says what each does. */
  const scopeSummary = (connection: ConnectionView) => {
    if (!connectors.isSuccess) return null;
    const effects = effectBySlug.get(connection.connectorSlug);
    return tallySummary(tallyEffects(connection.scopes.map((scope) => effects?.get(scope))));
  };

  const teamName = (id: string) => accessTeams.data?.find((team) => team.id === id)?.name ?? "the selected team";
  const secondary = secondaryFilterCount(params);
  const noConnections = connections.isSuccess && all.length === 0;

  const sortSelect = (className: string) => (
    <Select
      aria-label="Sort connections"
      value={params.sort}
      onChange={(event) => update({ sort: event.target.value as ConnectionSort })}
      className={className}
    >
      {(Object.keys(SORT_LABEL) as ConnectionSort[]).map((value) => (
        <option key={value} value={value}>
          Sort: {SORT_LABEL[value]}
        </option>
      ))}
    </Select>
  );
  const statusOptions = (Object.keys(STATUS_LABEL) as StatusFilter[])
    // Blocked only appears when something is, or when it is the chosen filter.
    .filter((value) => value !== "blocked" || counts.blocked > 0 || params.status === "blocked")
    .map((value) => ({ value, label: STATUS_LABEL[value], count: connections.data ? counts[value] : undefined }));

  return (
    <div className="space-y-8">
      <PageHeader
        title="Connections"
        description={
          <>
            A connector is a service ORBIT can reach; a connection is one account you have authorised for it.
            Agents use a connection only for the capabilities you allow, and ORBIT enforces that.{" "}
            <Link
              href={docRoute("guide/connections")}
              className="whitespace-nowrap font-medium text-foreground underline decoration-border-strong underline-offset-4 hover:decoration-foreground"
            >
              How connections work
            </Link>
          </>
        }
        actions={
          canWrite.allowed ? (
            <div className="flex flex-wrap gap-2">
              <Button asChild className={HEADER_PRIMARY}>
                <Link href="/connections/new">
                  <Plus /> New connection
                </Link>
              </Button>
              <ImportPortableButton />
            </div>
          ) : undefined
        }
      />

      {noConnections ? (
        <EmptyState
          icon={<Cable />}
          title="No connections yet"
          description={
            canWrite.allowed || canWrite.loading
              ? "Pick a service below, such as a GitHub or GitLab account, and store its credential. Then allow agents only the capabilities they need."
              : "A connection stores the credential for one service, such as a GitHub or GitLab account."
          }
          action={
            canWrite.allowed || canWrite.loading ? undefined : (
              <p className="text-[13px] text-muted-foreground">{canWrite.reason("add connections")}</p>
            )
          }
        />
      ) : (
        <Section title="Your connections" count={connections.isSuccess ? all.length : undefined}>
          <div className="space-y-3">
            <ListToolbar>
              <SearchField
                value={query}
                onChange={setQuery}
                placeholder="Filter by name, service or capability"
                label="Filter connections"
              />
              <Segmented
                label="Connection status"
                value={params.status}
                onChange={(status: StatusFilter) => update({ status })}
                options={statusOptions}
                className="max-[1399px]:hidden"
              />
              <div className="flex gap-2 md:ml-auto">
                <Select
                  aria-label="Connection status"
                  value={params.status}
                  onChange={(event) => update({ status: event.target.value as StatusFilter })}
                  className="min-w-0 flex-1 md:w-48 md:flex-none min-[1400px]:hidden"
                >
                  {statusOptions.map((option) => (
                    <option key={option.value} value={option.value}>
                      {option.label}
                      {option.count !== undefined ? ` (${option.count})` : ""}
                    </option>
                  ))}
                </Select>
                <Button
                  type="button"
                  variant="outline"
                  aria-expanded={filtersOpen}
                  aria-controls="connection-filters"
                  onClick={() => setFiltersOpen((open) => !open)}
                  className="shrink-0"
                >
                  <SlidersHorizontal /> Filters
                  {secondary ? (
                    <Badge variant="info" className="tabular ml-0.5 px-1.5">
                      {secondary}
                    </Badge>
                  ) : null}
                </Button>
                {sortSelect("w-auto max-sm:hidden")}
              </div>
            </ListToolbar>

            {filtersOpen ? (
              <div
                id="connection-filters"
                className="flex flex-col gap-2 rounded-lg border bg-subtle p-2 sm:flex-row sm:flex-wrap sm:items-center"
              >
                <Select
                  aria-label="Access team"
                  value={params.team}
                  onChange={(event) => update({ team: event.target.value })}
                  className="sm:w-auto sm:min-w-44"
                >
                  <option value="all">All access teams</option>
                  <option value="none">No access team</option>
                  {(accessTeams.data ?? []).map((team) => (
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
                {sortSelect("sm:hidden")}
                {hasAnyFilter(live) ? (
                  <Button type="button" variant="ghost" onClick={resetFilters} className="sm:ml-auto">
                    <RotateCcw /> Reset filters
                  </Button>
                ) : null}
              </div>
            ) : null}
          </div>

          {usage.isError && !usage.isKnown ? (
            <Callout
              tone="warning"
              title="Usage could not be loaded"
              action={
                <Button size="sm" variant="outline" onClick={usage.refetch} loading={usage.isFetching}>
                  Try again
                </Button>
              }
            >
              Which agents, teams, variable sets and worker setups use each connection is unknown until it
              loads.
            </Callout>
          ) : null}

          {connections.isLoading ? (
            <ListSkeleton />
          ) : connections.isError ? (
            <Callout
              tone="danger"
              title="Connections could not be loaded"
              action={
                <Button size="sm" variant="outline" onClick={() => void connections.refetch()} loading={connections.isFetching}>
                  Try again
                </Button>
              }
            >
              {errorMessage(connections.error)}
            </Callout>
          ) : visible.length ? (
            <>
              <ListCard
                columns={["Connection", "Status", "Used by", "Checked"]}
                accessColumn="Team & access"
                selectable={canShare.allowed}
                selectAll={
                  canShare.allowed
                    ? {
                        label: "Select all shown connections",
                        checked: allShownSelected,
                        indeterminate: selectedIds.length > 0 && !allShownSelected,
                        onChange: toggleAllShown,
                      }
                    : undefined
                }
              >
                {visible.map((connection) => (
                  <ConnectionRow
                    key={connection.id}
                    connection={connection}
                    summary={scopeSummary(connection)}
                    scopeLabel={scopeLabel}
                    users={usage.usersOf(connection.id)}
                    usageKnown={usage.isKnown}
                    selected={selected.has(connection.id)}
                    onSelect={
                      canShare.allowed
                        ? (checked) => setSelected((current) => toggleId(current, connection.id, checked))
                        : undefined
                    }
                  />
                ))}
              </ListCard>
              <ListCount shown={visible.length} total={all.length} singular="connection" plural="connections" />
              {/* At the end of the list, so it never pushes rows down; it stays in view while you scroll. */}
              {selectedIds.length && canShare.allowed ? (
                <div className="sticky bottom-[calc(4.25rem+env(safe-area-inset-bottom))] z-20 lg:bottom-6">
                  <SelectionBar
                    className="shadow-overlay"
                    count={selectedIds.length}
                    noun="connections"
                    allShownSelected={allShownSelected}
                    onSelectAllShown={toggleAllShown}
                    onClear={() => setSelected(new Set())}
                  >
                    <Button size="sm" variant="outline" onClick={() => setBulkOpen(true)}>
                      Change access
                    </Button>
                  </SelectionBar>
                </div>
              ) : null}
            </>
          ) : (
            <EmptyState
              icon={<Cable />}
              title={query.trim() ? `No connections match “${query.trim()}”` : "No connections in this view"}
              description={`${describeFilters(live, teamName)} Reset the filters to see all ${all.length} connections.`}
              action={
                <Button variant="outline" onClick={resetFilters}>
                  <RotateCcw /> Reset filters
                </Button>
              }
            />
          )}
        </Section>
      )}

      <BulkAccessDialog
        open={bulkOpen}
        onOpenChange={setBulkOpen}
        resource="connections"
        ids={selectedIds}
        onDone={() => {
          setSelected(new Set());
          void queryClient.invalidateQueries({ queryKey: queryKeys.connections });
        }}
      />

      <Catalogue
        connectors={connectors}
        perConnector={perConnector}
        // With no connections yet, the catalogue is the page; afterwards it steps aside.
        collapsed={!connections.isSuccess || all.length > 0}
      />
    </div>
  );
}

/** "Filtered by “prod”, Check failed, team QA, Private access." */
function describeFilters(params: ConnectionListParams, teamName: (id: string) => string): string {
  const parts = [
    params.q.trim() ? `“${params.q.trim()}”` : null,
    params.status !== "all" ? STATUS_LABEL[params.status] : null,
    params.team === "none" ? "no team" : params.team !== "all" ? `team ${teamName(params.team)}` : null,
    params.access !== "all" ? `${ACCESS_LABEL[params.access]} access` : null,
  ].filter(Boolean);
  return parts.length ? `Filtered by ${parts.join(", ")}.` : "";
}

function ConnectionRow({
  connection,
  summary,
  scopeLabel,
  users,
  usageKnown,
  selected,
  onSelect,
}: {
  connection: ConnectionView;
  summary: string | null;
  scopeLabel: (scope: string) => string;
  users: ConnectionUsers;
  usageKnown: boolean;
  selected: boolean;
  /** Left out for a role that has no bulk action, so the row shows no checkbox. */
  onSelect?: (checked: boolean) => void;
}) {
  const health = connectionHealth(connection);
  const allowed =
    summary ?? (connection.scopes.length ? `${connection.scopes.length} capabilities allowed` : "");
  const credential = connection.hasCredential ? null : (
    <span className="text-warning">No credential stored</span>
  );
  return (
    <ListRow
      checkbox={
        onSelect ? (
          <Checkbox
            data-target="lg"
            aria-label={`Select ${connection.name}`}
            checked={selected}
            onChange={(event) => onSelect(event.target.checked)}
          />
        ) : undefined
      }
      name={
        <>
          <p className="flex items-center gap-2">
            <Link href={`/connections/${connection.id}`} className={ROW_LINK}>
              {connection.name}
            </Link>
            <span className="hidden shrink-0 text-xs text-muted-foreground sm:inline">{connection.connectorName}</span>
          </p>
          {health === "blocked" ? (
            <p className="mt-0.5 text-[13px] text-destructive">
              Agents cannot use it until the credential is replaced.
            </p>
          ) : health === "error" && connection.lastCheckMessage ? (
            <p className="mt-0.5 line-clamp-2 text-[13px] text-warning" title={connection.lastCheckMessage}>
              Last check: {connection.lastCheckMessage}
            </p>
          ) : null}
          <p className="mt-0.5 line-clamp-1 text-[13px] text-muted-foreground">
            {connection.scopes.length ? connection.scopes.map(scopeLabel).join(", ") : "No capabilities allowed yet"}
          </p>
          <p className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
            <span className="sm:hidden">{connection.connectorName}</span>
            {allowed ? <span>{allowed}</span> : null}
            {credential}
            <span className="[@container(min-width:60rem)]:hidden">
              {usageKnown ? connectionUsageSummary(users) : "Usage unknown"}
            </span>
            <span className="[@container(min-width:40rem)]:hidden">
              {connection.lastCheckedAt ? `Checked ${relativeTime(connection.lastCheckedAt)}` : "Never checked"}
            </span>
          </p>
        </>
      }
      status={<Status meta={connectionStatus(connection)} />}
      access={<ResourceAccess ownerTeamId={connection.ownerTeamId} visibility={connection.visibility} />}
      details={<UsedBy usage={users} known={usageKnown} />}
      updated={
        <>
          <CellLabel>Checked</CellLabel>
          {connection.lastCheckedAt ? relativeTime(connection.lastCheckedAt) : "Never"}
        </>
      }
    />
  );
}

/** The Used by cell: links to the first users, the rest counted. */
function UsedBy({ usage, known }: { usage: ConnectionUsers; known: boolean }) {
  if (!known) return <p className="text-muted-foreground">Usage unknown</p>;
  const { users, hidden } = usage;
  if (!users.length && !hidden) return <p className="text-muted-foreground">Not used</p>;
  const first = users.slice(0, 2);
  const rest = users.length - first.length + hidden;
  return (
    <>
      <p className="truncate">
        <CellLabel>Used by</CellLabel>
        {first.map((user, index) => (
          <Fragment key={`${user.kind}-${user.id}`}>
            {user.href ? (
              <Link href={user.href} className={IN_ROW_LINK}>
                {user.name}
              </Link>
            ) : (
              user.name
            )}
            {index < first.length - 1 ? ", " : null}
          </Fragment>
        ))}
        {rest ? (
          <span className="text-muted-foreground">
            {first.length ? " " : ""}+{rest} {first.length ? "more" : "you cannot see"}
          </span>
        ) : null}
      </p>
      <p className="mt-0.5 truncate text-xs text-muted-foreground">{connectionUsageSummary(usage)}</p>
    </>
  );
}

function Catalogue({
  connectors,
  perConnector,
  collapsed,
}: {
  connectors: ReturnType<typeof useConnectors>;
  perConnector: Map<string, number>;
  collapsed: boolean;
}) {
  const body = connectors.isLoading ? (
    <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
      {Array.from({ length: 3 }).map((_, index) => (
        <Skeleton key={index} className="h-40 rounded-xl" />
      ))}
    </div>
  ) : connectors.isError ? (
    <Callout
      tone="danger"
      title="The connector catalogue could not be loaded"
      action={
        <Button size="sm" variant="outline" onClick={() => void connectors.refetch()} loading={connectors.isFetching}>
          Try again
        </Button>
      }
    >
      {errorMessage(connectors.error)}
    </Callout>
  ) : (
    <ConnectorGroups connectors={connectors.data ?? []} perConnector={perConnector} />
  );
  const description =
    "Each connector lists what its capabilities can do: act outside ORBIT, change data, or read only. You choose which ones a connection allows.";
  if (!collapsed) {
    return (
      <Section title="Connect a service" description={description}>
        {body}
      </Section>
    );
  }
  const count = connectors.data?.filter(isReady).length;
  return (
    <Disclosure
      title="Connect another service"
      summary={count ? `${count} connectors available` : undefined}
    >
      <p className="max-w-[68ch] text-[13px] text-muted-foreground">{description}</p>
      {body}
    </Disclosure>
  );
}

/** A connector an agent can use today: it has agent tools and is not the test double. */
// The mock connector is the demo's local target (#950 U9): agents can call it.
const isReady = (connector: ConnectorView) => Boolean(connector.agentTools);

/** Services agents can use come first; the rest sit under their own, quieter heading. */
function ConnectorGroups({
  connectors,
  perConnector,
}: {
  connectors: ConnectorView[];
  perConnector: Map<string, number>;
}) {
  const ready = connectors.filter(isReady);
  const later = connectors.filter((connector) => !isReady(connector));
  const grid = (items: ConnectorView[]) => (
    <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
      {items.map((connector) => (
        <ConnectorCard key={connector.id} connector={connector} existing={perConnector.get(connector.slug) ?? 0} />
      ))}
    </div>
  );
  return (
    <div className="space-y-4">
      {grid(ready)}
      {later.length ? (
        <Disclosure
          title="Not for agents yet"
          summary={later.map((connector) => connector.name).join(", ")}
        >
          <p className="mb-3 max-w-[68ch] text-[13px] text-muted-foreground">
            Agents cannot call these services as tools. A connection to one can still hold a credential
            that worker variables pass to a run.
          </p>
          {grid(later)}
        </Disclosure>
      ) : null}
    </div>
  );
}

function ConnectorCard({ connector, existing }: { connector: ConnectorView; existing: number }) {
  const canWrite = useCan("connections:write");
  const caps = (connector.capabilities ?? []) as Capability[];
  const auth = (connector.auth ?? []) as string[];
  const tally = tallyEffects(caps.map((cap) => cap.effect));
  return (
    <Card className="flex flex-col gap-3 p-4">
      <div className="flex items-start gap-3">
        {/* A neutral mark, not a brand logo: ORBIT does not ship third-party marks. */}
        <span
          aria-hidden
          className="flex h-9 w-9 shrink-0 items-center justify-center rounded-md border bg-subtle text-[13px] font-semibold text-muted-foreground"
        >
          {connector.name.slice(0, 2)}
        </span>
        <div className="min-w-0 flex-1 space-y-1">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <h3 className="text-[15px] font-semibold">{connector.name}</h3>
            {connector.webhooks ? (
              <Badge variant="outline">
                <Webhook className="h-3 w-3" aria-hidden /> Webhooks
              </Badge>
            ) : null}
          </div>
          <p className="text-[13px] text-muted-foreground">{connector.description}</p>
        </div>
      </div>
      {connector.agentTools ? null : (
        <p className="rounded-md border border-dashed px-2.5 py-1.5 text-xs text-muted-foreground">
          <span className="font-medium text-foreground">No agent tools yet.</span> Agents cannot call this service;
          an environment can still pass its credential to a run.
        </p>
      )}
      <div className="flex flex-wrap gap-1.5">
        {EFFECT_ORDER.filter((group) => tally[group] > 0).map((group) => (
          <Badge key={group} variant={EFFECT_BADGE[group].variant}>
            {EFFECT_BADGE[group].icon} {tally[group]} {EFFECT_NAME[group]}
          </Badge>
        ))}
        {auth.map((method) => (
          <Badge key={method} variant="outline">
            {authLabel(method)}
          </Badge>
        ))}
      </div>
      <div className="mt-auto flex items-center justify-between gap-2 pt-1">
        <span className="text-[13px] text-muted-foreground">
          {existing ? `${existing} ${existing === 1 ? "connection" : "connections"}` : "No connections"}
        </span>
        {canWrite.allowed ? (
          <Button asChild size="sm" variant="outline" aria-label={`Connect ${connector.name}`}>
            <Link href={`/connections/new?connector=${connector.slug}`}>
              <Plus /> Connect
            </Link>
          </Button>
        ) : null}
      </div>
    </Card>
  );
}
