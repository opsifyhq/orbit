"use client";

export const dynamic = "force-dynamic";

import { useMemo, useState } from "react";
import Link from "next/link";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { CalendarClock, Pause, Play } from "lucide-react";
import { toast } from "sonner";

import { ActionNotice } from "@/components/action-notice";
import { useCan } from "@/components/role-gate";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { EmptyState } from "@/components/ui/empty-state";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { PageHeader } from "@/components/ui/page-header";
import { ListCount, ListSkeleton, SearchField } from "@/components/ui/resource-list";
import { useConfirm } from "@/components/ui/confirm";
import { Status, type StatusMeta } from "@/components/ui/status";
import { ExecutionStatusBadge } from "@/components/ui/status-badge";
import { api } from "@/lib/api";
import { queryKeys, unwrap, useAgentTeams, useAllAgents, useTriggers } from "@/lib/queries";
import { ownerOnlySentence } from "@/lib/role-can";
import { describeSchedule } from "@/lib/schedule";
import { lastRun, scheduleConfig, scheduleRows, type ScheduleState } from "@/lib/schedule-list";
import type { Trigger } from "@/lib/types";
import { formatDateTime, relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

const STATE_META: Record<ScheduleState["label"], StatusMeta> = {
  On: { label: "On", tone: "success", shape: "solid" },
  Paused: { label: "Paused", tone: "warning", shape: "paused" },
  Skipped: { label: "Skipped", tone: "neutral", shape: "slash" },
};

/** Every schedule of every agent and agent team, the soonest first. */
export default function SchedulesPage() {
  const triggers = useTriggers();
  const agents = useAllAgents();
  const teams = useAgentTeams();
  const canWrite = useCan("triggers:write");
  const canStartWork = useCan("executions:create");
  const canWriteAgents = useCan("agents:write");
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const [search, setSearch] = useState("");
  const [failure, setFailure] = useState<{ id: string; text: string } | null>(null);

  const agentById = useMemo(() => new Map((agents.data?.items ?? []).map((agent) => [agent.id, agent])), [agents.data]);
  const teamById = useMemo(() => new Map((teams.data ?? []).map((team) => [team.id, team])), [teams.data]);
  const rows = useMemo(
    () =>
      scheduleRows(triggers.data ?? [], (id) =>
        agents.isPending ? undefined : (agentById.get(id)?.status ?? null),
      ).map((row) => {
        const { trigger } = row;
        const team = Boolean(trigger.agentTeamId);
        const name = team ? teamById.get(trigger.agentTeamId ?? "")?.name : agentById.get(trigger.agentId ?? "")?.name;
        return {
          ...row,
          config: scheduleConfig(trigger.config),
          last: lastRun(trigger),
          name: name ?? (team ? "Agent team" : agents.isPending ? "Agent" : "Another agent"),
          href: team ? `/agent-teams/${trigger.agentTeamId}` : `/agents/${trigger.agentId}`,
        };
      }),
    [triggers.data, agents.isPending, agentById, teamById],
  );
  const term = search.trim().toLowerCase();
  const shown = term ? rows.filter((row) => `${row.name} ${row.config.task}`.toLowerCase().includes(term)) : rows;

  const toggle = useMutation({
    mutationFn: async ({ id, enabled }: { id: string; enabled: boolean }) =>
      unwrap(await api.PATCH("/api/v1/triggers/{trigger_id}", { params: { path: { trigger_id: id } }, body: { enabled } })),
    onMutate: () => setFailure(null),
    onSuccess: (_, { enabled }) => toast.success(enabled ? "Schedule resumed" : "Schedule paused"),
    onError: (error, { id }) => setFailure({ id, text: errorMessage(error) }),
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: queryKeys.triggers });
      void queryClient.invalidateQueries({ queryKey: ["agent"] });
      void queryClient.invalidateQueries({ queryKey: queryKeys.agentTeams });
    },
  });

  async function change({ id, enabled: on, canResume }: Trigger, name: string) {
    const enabled = !on;
    if (!enabled) {
      const confirmed = await confirm({
        title: `Pause the schedule of ${name}?`,
        description: `It starts nothing until someone resumes it. ${
          canResume ? "" : `${ownerOnlySentence("resume this schedule")} `
        }A run it already started goes on: cancel that on its own page.`,
        confirmLabel: "Pause schedule",
      });
      if (!confirmed) return;
    }
    toggle.mutate({ id, enabled });
  }

  return (
    <div className="space-y-6">
      <PageHeader
        title="Schedules"
        description="Work that starts by itself: every schedule of every agent and agent team, the next one first."
        actions={
          canStartWork.allowed && canWriteAgents.allowed ? (
            <Button asChild variant="outline">
              <Link href="/work?when=schedule">
                <CalendarClock /> New schedule
              </Link>
            </Button>
          ) : undefined
        }
      />

      <StaleNotice what="This list" query={triggers} />
      {triggers.isLoading ? (
        <ListSkeleton />
      ) : triggers.isLoadingError ? (
        <LoadError title="Schedules could not be loaded" query={triggers} />
      ) : rows.length ? (
        <>
          <SearchField value={search} onChange={setSearch} placeholder="Agent, team or task" label="Filter schedules" />
          {shown.length ? (
            <Card className="overflow-hidden">
              <ul className="divide-y">
                {shown.map(({ trigger, state, config, name, href, last }) => (
                  <li key={trigger.id} className="px-4 py-3 sm:px-5">
                    <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:gap-4">
                      <Status meta={STATE_META[state.label]} className="shrink-0 sm:w-24" />
                      <div className="min-w-0 flex-1">
                        <p className="truncate text-sm font-medium">
                          <Link href={href} className="underline-offset-4 hover:underline">
                            {name}
                          </Link>
                        </p>
                        <p className="text-[13px]">{describeSchedule(config.cron, config.timezone)}</p>
                        {config.task ? (
                          <p className="line-clamp-2 break-words text-[13px] text-muted-foreground">{config.task}</p>
                        ) : null}
                        {state.note ? <p className="text-[13px] text-warning">{state.note}</p> : null}
                        {canWrite.allowed && !trigger.enabled && trigger.canPause && !trigger.canResume ? (
                          <p className="text-[13px] text-muted-foreground">{ownerOnlySentence("resume this schedule")}</p>
                        ) : null}
                      </div>
                      <div className="shrink-0 text-[13px] text-muted-foreground sm:text-right">
                        <p>{state.nextRunAt ? `Next ${formatDateTime(state.nextRunAt)}` : "No next run"}</p>
                        {last ? (
                          <p className="flex flex-wrap items-center gap-x-2 sm:justify-end">
                            <Link href={last.href} className="underline underline-offset-4 hover:text-foreground">
                              Last run {relativeTime(last.at)}
                            </Link>
                            <ExecutionStatusBadge status={last.status} waitingForApproval={last.waiting} className="text-xs" />
                          </p>
                        ) : (
                          <p>{trigger.lastFiredAt ? `Last ${relativeTime(trigger.lastFiredAt)}` : "Has not run yet"}</p>
                        )}
                      </div>
                      {canWrite.allowed && (trigger.enabled ? trigger.canPause : trigger.canResume) ? (
                        <Button
                          size="sm"
                          variant="outline"
                          className="self-start sm:self-center"
                          aria-label={`${trigger.enabled ? "Pause" : "Resume"} the schedule of ${name}`}
                          loading={toggle.isPending && toggle.variables.id === trigger.id}
                          onClick={() => void change(trigger, name)}
                        >
                          {trigger.enabled ? <Pause /> : <Play />} {trigger.enabled ? "Pause" : "Resume"}
                        </Button>
                      ) : null}
                    </div>
                    {failure && failure.id === trigger.id ? (
                      <ActionNotice className="mt-3" title="The schedule was not changed" onDismiss={() => setFailure(null)}>
                        {failure.text}
                      </ActionNotice>
                    ) : null}
                  </li>
                ))}
              </ul>
            </Card>
          ) : (
            <EmptyState
              icon={<CalendarClock />}
              title={`No schedules match “${search}”`}
              description="Try a shorter word, or clear the filter."
              action={
                <Button variant="outline" onClick={() => setSearch("")}>
                  Clear filter
                </Button>
              }
            />
          )}
          <ListCount shown={shown.length} total={rows.length} singular="schedule" plural="schedules" />
        </>
      ) : (
        <EmptyState
          icon={<CalendarClock />}
          title="No schedules yet"
          description="A schedule gives an agent the same task at set times, for example every weekday morning."
          action={
            canStartWork.allowed && canWriteAgents.allowed ? (
              <Button asChild>
                <Link href="/work?when=schedule">New schedule</Link>
              </Button>
            ) : canWriteAgents.loading ? undefined : (
              <p className="text-[13px] text-muted-foreground">{canWriteAgents.reason("add a schedule to an agent")}</p>
            )
          }
        />
      )}
    </div>
  );
}
