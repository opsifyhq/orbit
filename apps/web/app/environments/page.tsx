"use client";

import { useMemo, useState } from "react";
import Link from "next/link";
import { KeyRound, Plus } from "lucide-react";

import { useCan } from "@/components/role-gate";
import { BulkAccessDialog } from "@/components/bulk-access-dialog";
import { Button } from "@/components/ui/button";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { Checkbox } from "@/components/ui/checkbox";
import { EmptyState } from "@/components/ui/empty-state";
import { PageHeader } from "@/components/ui/page-header";
import { WorkerPages } from "@/components/workers/worker-pages";
import {
  ListCard,
  ListCount,
  ListRow,
  ListSkeleton,
  ListToolbar,
  ROW_LINK,
  SearchField,
  SelectAllButton,
  SelectionBar,
  toggleId,
  toggleShown,
} from "@/components/ui/resource-list";
import { Segmented } from "@/components/ui/segmented";
import { Select } from "@/components/ui/select";
import { ResourceAccess } from "@/components/ui/resource-access";
import { Status } from "@/components/ui/status";
import { VISIBILITY_LABELS } from "@/lib/access";
import { ENV_STATUS, brokenVariables, envState, variableSummary, type EnvState } from "@/lib/env-mapping-meta";
import { useEnvMappingUsage } from "@/lib/env-mappings";
import { useAccessTeams, useConnections, useEnvMappings } from "@/lib/queries";
import { relativeTime } from "@/lib/utils";

type Filter = "all" | EnvState;

const FILTER_LABEL: Record<Filter, string> = {
  all: "All",
  in_use: "In use",
  unused: "Unused",
  attention: "Needs attention",
};

export default function EnvironmentsPage() {
  // Worker variables are created and shared by roles that can change settings.
  const canManage = useCan("settings:write");
  const mappings = useEnvMappings();
  const connections = useConnections();
  const usage = useEnvMappingUsage();
  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [teamFilter, setTeamFilter] = useState("all");
  const [visibilityFilter, setVisibilityFilter] = useState("all");
  const accessTeams = useAccessTeams();
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [bulkOpen, setBulkOpen] = useState(false);

  const connectionById = useMemo(
    () => (connections.isSuccess ? new Map((connections.data ?? []).map((connection) => [connection.id, connection])) : null),
    [connections.isSuccess, connections.data],
  );
  const all = useMemo(() => mappings.data ?? [], [mappings.data]);
  const noEnvironments = mappings.isSuccess && all.length === 0;
  const rows = useMemo(
    () =>
      all.map((mapping) => {
        const users = usage.usedBy.get(mapping.id) ?? [];
        const broken = brokenVariables(mapping, connectionById);
        return { mapping, users, broken, state: envState(broken.length, users.length) };
      }),
    [all, usage.usedBy, connectionById],
  );
  // Status needs both answers; until then only "All" can be counted.
  const statusKnown = usage.known && Boolean(connectionById);
  const counts = useMemo(() => {
    const result: Record<Filter, number> = { all: rows.length, in_use: 0, unused: 0, attention: 0 };
    for (const row of rows) result[row.state] += 1;
    return result;
  }, [rows]);
  const visible = useMemo(() => {
    const terms = search.toLowerCase().split(/\s+/).filter(Boolean);
    return rows.filter(({ mapping, state }) => {
      if (filter !== "all" && state !== filter) return false;
      if (teamFilter === "none" && mapping.ownerTeamId) return false;
      if (teamFilter !== "all" && teamFilter !== "none" && mapping.ownerTeamId !== teamFilter) return false;
      if (visibilityFilter !== "all" && mapping.visibility !== visibilityFilter) return false;
      const haystack = [
        mapping.name,
        mapping.description,
        ...mapping.mappings.map((entry) => entry.envVar),
        ...mapping.mappings.map((entry) => connectionById?.get(entry.connectionId ?? "")?.name ?? ""),
      ]
        .join(" ")
        .toLowerCase();
      return terms.every((term) => haystack.includes(term));
    });
  }, [rows, filter, search, connectionById, teamFilter, visibilityFilter]);
  const accessFiltered = teamFilter !== "all" || visibilityFilter !== "all";
  // Only what is on screen: a selection made under another filter must not change unseen.
  const selectedIds = visible.map(({ mapping }) => mapping.id).filter((id) => selected.has(id));

  return (
    <div className="space-y-6">
      <PageHeader
        title="Worker variables"
        description="Sets of environment variables for worker processes. Each value comes from a connection's credential or a stored secret, so nothing is typed in plain text. Build a set once and attach it to any worker setup."
        actions={
          canManage.allowed ? (
            <Button asChild>
              <Link href="/environments/new">
                <Plus /> New variable set
              </Link>
            </Button>
          ) : undefined
        }
      />
      <WorkerPages />

      {/* With nothing to filter, the empty state stands alone. */}
      {noEnvironments ? null : (
      <ListToolbar>
        <SearchField value={search} onChange={setSearch} placeholder="Filter by name, variable or connection" label="Filter variable sets" />
        <Segmented
          label="Variable set status"
          value={filter}
          onChange={setFilter}
          options={(Object.keys(FILTER_LABEL) as Filter[]).map((value) => ({
            value,
            label: FILTER_LABEL[value],
            count: mappings.data && (value === "all" || statusKnown) ? counts[value] : undefined,
          }))}
        />
        <div className="flex flex-wrap gap-2">
          <Select aria-label="Access team" value={teamFilter} onChange={(event) => setTeamFilter(event.target.value)} className="w-auto min-w-40">
            <option value="all">All access teams</option>
            <option value="none">No access team</option>
            {(accessTeams.data ?? []).map((team) => <option key={team.id} value={team.id}>{team.name}</option>)}
          </Select>
          <Select aria-label="Filter by visibility" value={visibilityFilter} onChange={(event) => setVisibilityFilter(event.target.value)} className="w-auto min-w-40">
            <option value="all">All access</option>
            {Object.entries(VISIBILITY_LABELS).map(([value, label]) => (
              <option key={value} value={value}>{label}</option>
            ))}
          </Select>
          {canManage.allowed ? (
            <SelectAllButton
              count={visible.length}
              selected={selectedIds.length}
              onSelectAll={() => setSelected(new Set(visible.map(({ mapping }) => mapping.id)))}
            />
          ) : null}
        </div>
      </ListToolbar>
      )}

      <SelectionBar
        count={selectedIds.length}
        noun="variable sets"
        allShownSelected={visible.length > 0 && selectedIds.length === visible.length}
        onSelectAllShown={(checked) => setSelected((current) => toggleShown(current, visible.map(({ mapping }) => mapping.id), checked))}
        onClear={() => setSelected(new Set())}
      >
        <Button size="sm" variant="outline" onClick={() => setBulkOpen(true)}>
          Change access
        </Button>
      </SelectionBar>

      <BulkAccessDialog
        open={bulkOpen}
        onOpenChange={setBulkOpen}
        resource="env_mappings"
        ids={selectedIds}
        onDone={() => setSelected(new Set())}
      />

      <StaleNotice what="This list" query={mappings} />
      {mappings.isLoading ? (
        <ListSkeleton />
      ) : mappings.isLoadingError ? (
        <LoadError title="Worker variables could not be loaded" query={mappings} />
      ) : visible.length ? (
        <>
          <ListCard columns={["Variable set", "Status", "Used by", "Updated"]} accessColumn="Team & access" selectable={canManage.allowed}>
            {visible.map(({ mapping, users, broken, state }) => {
              const count = mapping.mappings.length;
              const usedByText = !usage.known
                ? "Checking"
                : users.length
                  ? users.map((user) => user.name).join(", ")
                  : "No worker setup";
              return (
                <ListRow
                  key={mapping.id}
                  checkbox={
                    canManage.allowed ? (
                      <Checkbox
                        aria-label={`Select ${mapping.name}`}
                        checked={selected.has(mapping.id)}
                        onChange={(event) => setSelected((current) => toggleId(current, mapping.id, event.target.checked))}
                      />
                    ) : undefined
                  }
                  name={
                    <>
                      <p className="flex items-center gap-2">
                        <Link href={`/environments/${mapping.id}`} className={ROW_LINK}>
                          {mapping.name}
                        </Link>
                        <span className="tabular hidden shrink-0 text-xs text-muted-foreground sm:inline">
                          {count} {count === 1 ? "variable" : "variables"}
                        </span>
                      </p>
                      <p className="mt-0.5 line-clamp-1 font-mono text-xs text-muted-foreground" title={mapping.mappings.map((entry) => entry.envVar).join(", ")}>
                        {variableSummary(mapping)}
                      </p>
                      <p className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground [@container(min-width:60rem)]:hidden">
                        <span className="tabular sm:hidden">
                          {count} {count === 1 ? "variable" : "variables"}
                        </span>
                        <span>{usage.known ? (users.length ? `Used by ${users.length}` : "Not attached") : "Checking"}</span>
                        <span>{relativeTime(mapping.updatedAt)}</span>
                      </p>
                    </>
                  }
                  status={statusKnown ? <Status meta={ENV_STATUS[state]} /> : <span className="text-xs text-muted-foreground">…</span>}
                  access={<ResourceAccess ownerTeamId={mapping.ownerTeamId} visibility={mapping.visibility} />}
                  details={
                    <>
                      <p className="truncate" title={usedByText}>
                        {usedByText}
                      </p>
                      <p className={broken.length ? "mt-0.5 truncate text-xs text-warning" : "mt-0.5 truncate text-xs text-muted-foreground"}>
                        {broken.length
                          ? `${broken.join(", ")} would be empty`
                          : mapping.description || "No description"}
                      </p>
                    </>
                  }
                  updated={relativeTime(mapping.updatedAt)}
                />
              );
            })}
          </ListCard>
          <ListCount shown={visible.length} total={counts[filter]} singular="variable set" plural="variable sets" />
        </>
      ) : (
        <EmptyState
          icon={<KeyRound />}
          title={
            all.length === 0
              ? "No variable sets yet"
              : search || accessFiltered
                ? "No variable sets match these filters"
                : `No variable sets that are “${FILTER_LABEL[filter].toLowerCase()}”`
          }
          description={
            all.length === 0
              ? canManage.allowed || canManage.loading
                ? "A variable set groups variables under one name, for example GITLAB_TOKEN taken from your GitLab connection. Create one, then attach it to a worker setup."
                : "A variable set groups variables under one name, for example GITLAB_TOKEN taken from a GitLab connection, for a worker setup to use."
              : search || accessFiltered
                ? "Clear the filters to see every variable set."
                : "Variable sets with another status are one tap away in the filter."
          }
          action={
            all.length > 0 && (search || accessFiltered) ? (
              <Button
                variant="outline"
                onClick={() => {
                  setSearch("");
                  setFilter("all");
                  setTeamFilter("all");
                  setVisibilityFilter("all");
                }}
              >
                Clear filters
              </Button>
            ) : all.length === 0 ? (
              canManage.allowed ? (
                <Button asChild variant="outline">
                  <Link href="/environments/new">
                    <Plus /> New variable set
                  </Link>
                </Button>
              ) : canManage.loading ? undefined : (
                <p className="text-[13px] text-muted-foreground">{canManage.reason("create worker variables")}</p>
              )
            ) : (
              <Button variant="outline" onClick={() => setFilter("all")}>
                Show all variable sets
              </Button>
            )
          }
        />
      )}
    </div>
  );
}
