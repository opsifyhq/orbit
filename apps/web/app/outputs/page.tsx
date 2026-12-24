"use client";

import { useEffect, useMemo, useState } from "react";
import Link from "next/link";
import { Megaphone, Plus } from "lucide-react";

import { useCan } from "@/components/role-gate";
import { Button } from "@/components/ui/button";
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
import { ResourceAccess } from "@/components/ui/resource-access";
import { Status } from "@/components/ui/status";
import {
  OUTPUT_STATUS,
  deliveryFailed,
  deliveryReason,
  eventsLabel,
  kindLabel,
  outputProblem,
  outputState,
  type OutputState,
} from "@/lib/output-meta";
import type { OutputView } from "@/lib/outputs";
import { partialAgents } from "@/lib/agent-list";
import { useAgentTeams, useAllAgents, useOutputs } from "@/lib/queries";
import { relativeTime } from "@/lib/utils";

type Filter = "all" | OutputState;

const FILTER_LABEL: Record<Filter, string> = {
  all: "All",
  sending: "On",
  failing: "Failing",
  off: "Off",
  incomplete: "Cannot send",
};

/** "Delivered 5 minutes ago", "Failed 2 hours ago · HTTP 404" or "Nothing sent yet". */
function lastDeliveryText(output: OutputView): string {
  const last = output.lastDelivery;
  if (!last) return "Nothing sent yet";
  const when = relativeTime(last.updatedAt);
  const reason = deliveryReason(last);
  switch (last.status) {
    case "succeeded":
      return `Delivered ${when}`;
    case "failed":
    case "dead":
      return `Failed ${when}${reason ? ` · ${reason}` : ""}`;
    case "pending":
      return last.attempts > 0 ? `Retrying${reason ? ` · ${reason}` : ""}` : "Queued";
    case "sending":
      return "Sending now";
    default:
      return `Skipped ${when}`;
  }
}

export default function OutputsPage() {
  // Notifications are created by roles that can change settings.
  const canManage = useCan("settings:write");
  const outputs = useOutputs();
  // Start work links here with returnTo=work after saving its draft: keep the way back.
  // Read after mount, as the agent create page does, so no Suspense boundary is needed.
  const [returnToWork, setReturnToWork] = useState(false);
  useEffect(() => {
    setReturnToWork(new URLSearchParams(window.location.search).get("returnTo") === "work");
  }, []);
  const newHref = returnToWork ? "/outputs/new?returnTo=work" : "/outputs/new";
  const agents = useAllAgents();
  const teams = useAgentTeams();
  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState<Filter>("all");

  const appliesTo = useMemo(() => {
    const agentNames = new Map((agents.data?.items ?? []).map((agent) => [agent.id, agent.name]));
    const teamNames = new Map((teams.data ?? []).map((team) => [team.id, team.name]));
    return (output: OutputView) => {
      if (output.teamId) return teamNames.get(output.teamId) ?? "A team you cannot see";
      const ids = output.agentIds?.length
        ? output.agentIds
        : output.agentId
          ? [output.agentId]
          : [];
      if (!ids.length) return "Every agent";
      const other = agents.isSuccess && !partialAgents(agents.data) ? "An agent you cannot see" : "Another agent";
      return ids.map((id) => agentNames.get(id) ?? other).join(", ");
    };
  }, [agents.data, agents.isSuccess, teams.data]);

  const targetAccess = useMemo(() => {
    const agentMap = new Map((agents.data?.items ?? []).map((agent) => [agent.id, agent]));
    const teamMap = new Map((teams.data ?? []).map((team) => [team.id, team]));
    return (output: OutputView) => {
      if (output.teamId) {
        const team = teamMap.get(output.teamId);
        return team ? { ownerTeamId: team.ownerTeamId, visibility: team.visibility } : { ownerTeamId: null, visibility: "private" };
      }
      const ids = output.agentIds?.length ? output.agentIds : output.agentId ? [output.agentId] : [];
      if (!ids.length) return { ownerTeamId: null, visibility: "org" };
      const agentsForTarget = ids.map((id) => agentMap.get(id)).filter((agent): agent is NonNullable<typeof agent> => Boolean(agent));
      return agentsForTarget.length === 1
        ? { ownerTeamId: agentsForTarget[0].ownerTeamId, visibility: agentsForTarget[0].visibility }
        : { ownerTeamId: null, visibility: "org" };
    };
  }, [agents.data, teams.data]);

  const all = useMemo(() => outputs.data ?? [], [outputs.data]);
  const counts = useMemo(() => {
    const result: Record<Filter, number> = { all: all.length, sending: 0, failing: 0, off: 0, incomplete: 0 };
    for (const output of all) result[outputState(output)] += 1;
    return result;
  }, [all]);
  const visible = useMemo(() => {
    const terms = search.toLowerCase().split(/\s+/).filter(Boolean);
    return all.filter((output) => {
      if (filter !== "all" && outputState(output) !== filter) return false;
      const haystack = `${output.name} ${kindLabel(output.kind)} ${appliesTo(output)} ${output.template ?? ""}`.toLowerCase();
      return terms.every((term) => haystack.includes(term));
    });
  }, [all, filter, search, appliesTo]);

  return (
    <div className="space-y-6">
      <PageHeader
        back={returnToWork ? { href: "/work", label: "Start work" } : undefined}
        title="Notifications"
        description="Send results to Slack, Mattermost, Telegram, email, an S3 bucket or a webhook when a run finishes, so people hear about them without watching ORBIT."
        actions={
          canManage.allowed ? (
            <Button asChild>
              <Link href={newHref}>
                <Plus /> New notification
              </Link>
            </Button>
          ) : undefined
        }
      />

      <ListToolbar>
        <SearchField
          value={search}
          onChange={setSearch}
          placeholder="Filter by name, destination or agent"
          label="Filter notifications"
        />
        <Segmented
          label="Notification status"
          value={filter}
          onChange={setFilter}
          options={(Object.keys(FILTER_LABEL) as Filter[]).map((value) => ({
            value,
            label: FILTER_LABEL[value],
            count: outputs.data ? counts[value] : undefined,
          }))}
        />
      </ListToolbar>

      <StaleNotice what="This list" query={outputs} />
      {outputs.isLoading ? (
        <ListSkeleton />
      ) : outputs.isLoadingError ? (
        <LoadError title="Notifications could not be loaded" query={outputs} />
      ) : visible.length ? (
        <>
          <ListCard columns={["Notification", "Status", "Sends", "Updated"]} accessColumn="Applies to" selectable={false}>
            {visible.map((output) => {
              const problem = outputProblem(output);
              const target = appliesTo(output);
              const when = eventsLabel(output.events);
              const last = lastDeliveryText(output);
              return (
                <ListRow
                  key={output.id}
                  name={
                    <>
                      <p className="flex items-center gap-2">
                        <Link href={`/outputs/${output.id}`} className={ROW_LINK}>
                          {output.name}
                        </Link>
                        <span className="shrink-0 text-xs text-muted-foreground">{kindLabel(output.kind)}</span>
                      </p>
                      <p className="mt-0.5 line-clamp-1 text-[13px] text-muted-foreground">
                        {problem ? <span className="text-warning">{problem.text}</span> : target}
                      </p>
                      <p className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground [@container(min-width:60rem)]:hidden">
                        {problem ? <span>{target}</span> : null}
                        <span>{when}</span>
                        <span className={deliveryFailed(output.lastDelivery) ? "text-destructive" : undefined}>{last}</span>
                      </p>
                    </>
                  }
                  status={<Status meta={OUTPUT_STATUS[outputState(output)]} />}
                  access={
                    <>
                      <span className="block truncate text-[13px] font-medium">{target}</span>
                      <ResourceAccess {...targetAccess(output)} />
                    </>
                  }
                  details={
                    <>
                      <p className="truncate">{when}</p>
                      <p
                        className={
                          deliveryFailed(output.lastDelivery)
                            ? "mt-0.5 truncate text-xs text-destructive"
                            : "mt-0.5 truncate text-xs text-muted-foreground"
                        }
                        title={output.lastDelivery?.error ?? undefined}
                      >
                        {last}
                      </p>
                    </>
                  }
                  updated={relativeTime(output.updatedAt)}
                />
              );
            })}
          </ListCard>
          <ListCount shown={visible.length} total={counts[filter]} singular="notification" plural="notifications" />
        </>
      ) : (
        <EmptyState
          icon={<Megaphone />}
          title={
            search
              ? `No notifications match “${search}”`
              : all.length === 0
                ? "No notifications yet"
                : `No notifications that are “${FILTER_LABEL[filter].toLowerCase()}”`
          }
          description={
            search
              ? "Try a shorter term, or clear the filter to see every notification."
              : all.length === 0
                ? canManage.allowed || canManage.loading
                  ? "Add a notification to send results to Slack, Mattermost, Telegram, email, an S3 bucket or a webhook when an agent or team run succeeds, fails or is cancelled."
                  : "A notification sends results to Slack, Mattermost, Telegram, email, an S3 bucket or a webhook when an agent or team run succeeds, fails or is cancelled."
                : "Notifications with another status are one tap away in the filter."
          }
          action={
            search ? (
              <Button variant="outline" onClick={() => setSearch("")}>
                Clear filter
              </Button>
            ) : all.length === 0 ? (
              canManage.allowed ? (
                <Button asChild variant="outline">
                  <Link href={newHref}>
                    <Plus /> New notification
                  </Link>
                </Button>
              ) : canManage.loading ? undefined : (
                <p className="text-[13px] text-muted-foreground">{canManage.reason("create notifications")}</p>
              )
            ) : (
              <Button variant="outline" onClick={() => setFilter("all")}>
                Show all notifications
              </Button>
            )
          }
        />
      )}
    </div>
  );
}
