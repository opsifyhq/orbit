"use client";

export const dynamic = "force-dynamic";

import { useEffect, useState } from "react";
import Link from "next/link";
import { Play } from "lucide-react";

import { DeliveryBadge } from "@/components/teams/delivery-result";
import { resultCodeHost } from "@/lib/delivery-result";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { EmptyState } from "@/components/ui/empty-state";
import { PageHeader } from "@/components/ui/page-header";
import {
  ListCard,
  ListCount,
  ListRow,
  ListSkeleton,
  ListToolbar,
  ROW_LINK,
  SearchField,
} from "@/components/ui/resource-list";
import { Segmented } from "@/components/ui/segmented";
import { ExecutionStatusBadge } from "@/components/ui/status-badge";
import { useAgentTeams, usePagedTeamRuns } from "@/lib/queries";
import { formatDuration, relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

type Filter = "active" | "archived" | "all";

/** Every agent team run, in the same list layout as the registries. */
export default function TeamRunsPage() {
  const [filter, setFilter] = useState<Filter>("active");
  const [search, setSearch] = useState("");
  // The server does the filtering; avoid a request for every keystroke.
  const [searchQuery, setSearchQuery] = useState("");
  useEffect(() => {
    const timer = window.setTimeout(() => setSearchQuery(search.trim()), 200);
    return () => window.clearTimeout(timer);
  }, [search]);

  const runs = usePagedTeamRuns({
    archived: filter === "all" ? undefined : filter === "archived",
    q: searchQuery || undefined,
    limit: 100,
  });
  const teams = useAgentTeams();
  const teamName = (id: string) => teams.data?.find((team) => team.id === id)?.name;
  const all = runs.items;
  const total = runs.total;

  return (
    <div className="space-y-6">
      <PageHeader
        title="Team runs"
        description="Every run of every agent team. Open one to follow its steps; start new runs from a team."
      />

      <ListToolbar>
        <SearchField value={search} onChange={setSearch} placeholder="Filter by task, team or status" label="Filter runs" />
        <Segmented
          label="Show runs"
          value={filter}
          onChange={setFilter}
          options={[
            { value: "active", label: "Not archived" },
            { value: "archived", label: "Archived" },
            { value: "all", label: "All" },
          ]}
        />
      </ListToolbar>

      <StaleNotice what="This list" query={runs} />
      {runs.isLoading ? (
        <ListSkeleton />
      ) : runs.isLoadingError ? (
        <LoadError title="Runs could not be loaded" query={runs} />
      ) : all.length ? (
        <>
          <ListCard columns={["Run", "Status", "Team", "Created"]} selectable={false}>
            {all.map((run) => {
              const task = String(run.input.task ?? "") || "Agent team run";
              const team = teamName(run.teamId) ?? "Agent team";
              return (
                <ListRow
                  key={run.id}
                  name={
                    <>
                      <Link href={`/agent-teams/runs/${run.id}`} className={`block ${ROW_LINK}`}>
                        {task}
                      </Link>
                      {run.error ? (
                        <p className="mt-0.5 line-clamp-1 text-[13px] text-destructive">{run.error}</p>
                      ) : (
                        <p className="mt-0.5 line-clamp-1 text-[13px] text-muted-foreground">
                          {run.finishedAt ? `Took ${formatDuration(run.createdAt, run.finishedAt)}` : "Not finished"}
                        </p>
                      )}
                      {/* A run can end well without delivering: say so next to its status. */}
                      {run.delivery && run.delivery.result !== "completed" ? (
                        <DeliveryBadge
                          result={run.delivery.result}
                          codeHost={resultCodeHost(run.delivery)}
                          className="mt-1"
                        />
                      ) : null}
                      <p className="mt-1.5 flex flex-wrap gap-x-3 text-xs text-muted-foreground [@container(min-width:60rem)]:hidden">
                        <span>{team}</span>
                        <span>{relativeTime(run.createdAt)}</span>
                      </p>
                    </>
                  }
                  status={<ExecutionStatusBadge status={run.status} waitingForApproval={run.waitingForApproval} />}
                  details={<p className="truncate">{team}</p>}
                  updated={relativeTime(run.createdAt)}
                />
              );
            })}
          </ListCard>
          <ListCount shown={all.length} total={total} singular="run" plural="runs" verb="shown" />
          {runs.hasNextPage ? (
            <div className="mt-3">
              <Button
                variant="outline"
                loading={runs.isFetchingNextPage}
                onClick={() => void runs.fetchNextPage()}
              >
                Load older runs
              </Button>
            </div>
          ) : null}
          {runs.nextPageError ? (
            <Callout tone="danger" title="Older runs could not be loaded">
              {errorMessage(runs.nextPageError)}
            </Callout>
          ) : null}
        </>
      ) : (
        <EmptyState
          icon={<Play />}
          title={search ? `No runs match “${search}”` : filter === "active" ? "No runs yet" : `No ${filter === "all" ? "" : "archived "}runs`}
          description={
            search
              ? "Try a shorter term, or clear the filter."
              : filter === "active"
                ? "Open a team and choose Run. Its runs show up here."
                : "Nothing matches this filter."
          }
          action={
            search ? (
              <Button variant="outline" onClick={() => setSearch("")}>
                Clear filter
              </Button>
            ) : filter !== "active" ? (
              <Button variant="outline" onClick={() => setFilter("active")}>
                Show active runs
              </Button>
            ) : (
              <Button asChild variant="outline">
                <Link href="/agent-teams">Open agent teams</Link>
              </Button>
            )
          }
        />
      )}
    </div>
  );
}
