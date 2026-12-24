"use client";

import { useState } from "react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { Ellipsis, ListTodo, Play, Plus } from "lucide-react";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
import { DeliveryBadge } from "@/components/teams/delivery-result";
import { QueueRecovery } from "@/components/teams/queue-recovery";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { EmptyState } from "@/components/ui/empty-state";
import { Field } from "@/components/ui/field";
import { Skeleton } from "@/components/ui/skeleton";
import { ExecutionStatusBadge } from "@/components/ui/status-badge";
import { Textarea } from "@/components/ui/textarea";
import { queryKeys, useTeamQueue } from "@/lib/queries";
import {
  cancelTeamQueueItem,
  claimUnconfirmed,
  resolveTeamQueueClaim,
  enqueueTeamItems,
  requeueTeamQueueItem,
  retryTeamQueueItem,
  runTeamQueueItem,
  type TeamQueueItem,
} from "@/lib/teams";
import type { AgentTeam } from "@/lib/types";
import { claimReleaseLine } from "@/lib/claim-release";
import { nextStep } from "@/lib/delivery-result";
import { queueSyncBadge } from "@/lib/issue-sync";
import { holdButton, holdLine, needsDecision } from "@/lib/recovery";
import { enqueueSummary } from "@/lib/team-queue";
import { relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

/** Parse "key" or "key|repository" lines into queue items. */
function parseItems(text: string) {
  return text
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => {
      const [externalKey, repository] = line.split("|").map((value) => value.trim());
      return { externalKey, repository: repository || undefined, payload: {} };
    });
}

/** The team's work queue, shown on the team page: add items, run them, follow them up. */
export function TeamQueue({ team }: { team: AgentTeam }) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const queue = useTeamQueue(team.id);
  // Everyone who can see the team reads its queue. Adding, running, retrying and
  // cancelling items need a role that can start executions, and a team this person may use.
  const canRun = useCan("executions:create", team.canUse, "use");
  const canCancel = useCan("executions:cancel", team.canUse, "use").allowed;
  const [text, setText] = useState("");
  const [busy, setBusy] = useState<string | null>(null);

  const items = queue.data ?? [];
  const pending = items.filter((item) => item.status === "pending" && !claimUnconfirmed(item));
  const source = team.definition.workSource;
  const cancellable = (item: TeamQueueItem) => canCancel && (item.status === "pending" || item.status === "running");
  const released = (item: TeamQueueItem) => claimReleaseLine(item, source?.claimLabel);

  const [recovering, setRecovering] = useState<TeamQueueItem | null>(null);

  async function refresh() {
    await queryClient.invalidateQueries({ queryKey: queryKeys.teamQueue(team.id) });
    void queryClient.invalidateQueries({ queryKey: queryKeys.teamRuns });
  }

  /** Runs one queue action; resolves to whether it succeeded. The list is refreshed either way. */
  async function act<T>(
    key: string,
    action: () => Promise<T>,
    success: string | ((result: T) => string),
  ): Promise<boolean> {
    setBusy(key);
    try {
      const result = await action();
      toast.success(typeof success === "function" ? success(result) : success);
      return true;
    } catch (error) {
      toast.error(errorMessage(error));
      return false;
    } finally {
      // A failure can still have changed the queue (some items started before one failed).
      await refresh().catch(() => undefined);
      setBusy(null);
    }
  }

  async function add() {
    const parsed = parseItems(text);
    if (!parsed.length) return;
    const added = await act(
      "add",
      () => enqueueTeamItems(team.id, parsed),
      enqueueSummary,
    );
    // Keep what was typed when the server refused it.
    if (added) setText("");
  }

  async function runOne(item: TeamQueueItem) {
    setBusy(item.id);
    try {
      const detail = await runTeamQueueItem(team.id, item.id);
      await refresh();
      router.push(`/agent-teams/runs/${detail.run.id}`);
    } catch (error) {
      toast.error(errorMessage(error));
      setBusy(null);
    }
  }

  async function runPending() {
    await act(
      "pending",
      async () => {
        let started = 0;
        for (const item of pending) {
          try {
            await runTeamQueueItem(team.id, item.id);
            started += 1;
          } catch (error) {
            // Say how far it got: the earlier items are already running.
            throw new Error(
              `${started} of ${pending.length} started, then: ${errorMessage(error)}`,
            );
          }
        }
      },
      `${pending.length === 1 ? "1 item" : `${pending.length} items`} started`,
    );
  }

  return (
    <div className="grid gap-5 lg:grid-cols-[minmax(0,1fr)_20rem] [&>*]:min-w-0">
      <Card className="overflow-hidden">
        <CardHeader className="flex-row flex-wrap items-center justify-between gap-2 space-y-0">
          <CardTitle as="h2">
            In the queue <span className="tabular ml-1 text-sm font-normal text-muted-foreground">{items.length}</span>
          </CardTitle>
          {canRun.allowed ? (
            <Button size="sm" onClick={() => void runPending()} loading={busy === "pending"} disabled={!pending.length || Boolean(busy)}>
              <Play /> Run {pending.length} pending
            </Button>
          ) : null}
        </CardHeader>
        {queue.isRefetchError ? (
          <CardContent>
            <StaleNotice what="The queue" query={queue} />
          </CardContent>
        ) : null}
        {queue.isLoading ? (
          <CardContent>
            <Skeleton className="h-14" />
          </CardContent>
        ) : queue.isLoadingError ? (
          <CardContent>
            <LoadError title="The queue could not be loaded" query={queue} />
          </CardContent>
        ) : !items.length ? (
          <CardContent>
            <EmptyState
              icon={<ListTodo />}
              title="The queue is empty"
              description={
                source?.enabled
                  ? "The work source adds matching issues here as it finds them."
                  : "Add items here, or turn on a work source in the team settings to fill it automatically."
              }
            />
          </CardContent>
        ) : (
          <ul className="divide-y border-t">
            {items.map((item) => (
              <li key={item.id} className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3 sm:px-5">
                <div className="min-w-0 flex-1 space-y-0.5">
                  <p className="break-all font-mono text-[13px]">{item.externalKey}</p>
                  <p className="break-all text-xs text-muted-foreground">
                    {item.repository ?? "Team repository"}
                    {`, updated ${relativeTime(item.updatedAt)}`}{item.attempts > 1 ? `, attempt ${item.attempts} of ${item.maxAttempts}` : ""}
                  </p>
                  {item.error ? <p className="break-words text-[13px] text-destructive">{item.error}</p> : null}
                  {item.status !== "pending" && nextStep(item.nextAction, false, source?.provider, item.delivery) ? (
                    <p className="break-words text-[13px] text-muted-foreground">
                      {nextStep(item.nextAction, false, source?.provider, item.delivery)}
                    </p>
                  ) : null}
                  {holdLine(item, source?.provider) ? (
                    <p className="break-words text-[13px] text-destructive">{holdLine(item, source?.provider)}</p>
                  ) : null}
                  {released(item) ? (
                    <p
                      className={
                        released(item)?.attention
                          ? "break-words text-[13px] text-destructive"
                          : "break-words text-[13px] text-muted-foreground"
                      }
                    >
                      {released(item)?.text}
                    </p>
                  ) : null}
                  {claimUnconfirmed(item) ? (
                    <p className="break-words text-[13px] text-destructive">
                      {item.claimState === "ambiguous"
                        ? "Cannot start: the claim at the work source needs your decision"
                        : "Cannot start yet: the claim at the work source is not confirmed"}
                      {item.claimError ? ` (${item.claimError})` : ""}.
                      {item.claimState === "claiming" && item.claimNextAt
                        ? ` Next check ${relativeTime(item.claimNextAt)}.`
                        : ""}
                    </p>
                  ) : null}
                </div>
                <div className="flex shrink-0 flex-wrap items-center gap-2">
                  <ExecutionStatusBadge status={item.status} />
                  {item.status === "succeeded" || item.status === "running" ? null : (
                    <DeliveryBadge result={item.delivery} codeHost={source?.provider} />
                  )}
                  {queueSyncBadge(item.syncState) ? (
                    <Badge variant={queueSyncBadge(item.syncState)!.tone}>{queueSyncBadge(item.syncState)!.label}</Badge>
                  ) : null}
                  {item.teamRunId ? (
                    <Button asChild size="sm" variant="ghost">
                      <Link href={`/agent-teams/runs/${item.teamRunId}`}>Open run</Link>
                    </Button>
                  ) : null}
                  {needsDecision(item) && canRun.allowed ? (
                    <Button size="sm" variant="outline" onClick={() => setRecovering(item)}>
                      {holdButton(item)}
                    </Button>
                  ) : null}
                  {canRun.allowed && item.status === "pending" && !claimUnconfirmed(item) && !needsDecision(item) ? (
                    <Button
                      size="sm"
                      variant="outline"
                      loading={busy === item.id}
                      disabled={Boolean(busy)}
                      onClick={() => void runOne(item)}
                    >
                      <Play /> Run
                    </Button>
                  ) : null}
                  {canRun.allowed && !needsDecision(item) && (item.status === "failed" || item.status === "cancelled" || claimUnconfirmed(item) || cancellable(item)) ? (
                    <DropdownMenu>
                      <DropdownMenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={`More actions for ${item.externalKey}`}>
                          <Ellipsis />
                        </Button>
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="end">
                        {item.status === "failed" || item.status === "cancelled" ? (
                          <>
                            <DropdownMenuItem
                              disabled={Boolean(busy)}
                              onSelect={() => void act(item.id, () => retryTeamQueueItem(team.id, item.id), "Queued for retry")}
                            >
                              Retry
                            </DropdownMenuItem>
                            <DropdownMenuItem
                              disabled={Boolean(busy)}
                              onSelect={() => void act(item.id, () => requeueTeamQueueItem(team.id, item.id), "Requeued")}
                            >
                              Requeue
                            </DropdownMenuItem>
                            {item.teamRunId ? (
                              <DropdownMenuItem onSelect={() => setRecovering(item)}>Runs and recovery</DropdownMenuItem>
                            ) : null}
                          </>
                        ) : null}
                        {claimUnconfirmed(item) ? (
                          <>
                            <DropdownMenuItem
                              disabled={Boolean(busy)}
                              onSelect={() => void act(item.id, () => resolveTeamQueueClaim(team.id, item.id, "recheck"), "The claim is checked at the next poll")}
                            >
                              Check again
                            </DropdownMenuItem>
                            <DropdownMenuItem
                              disabled={Boolean(busy)}
                              onSelect={() => void act(item.id, () => resolveTeamQueueClaim(team.id, item.id, "confirm"), "Claim confirmed")}
                            >
                              Confirm claim
                            </DropdownMenuItem>
                          </>
                        ) : null}
                        {cancellable(item) ? (
                          <DropdownMenuItem
                            destructive
                            disabled={Boolean(busy)}
                            onSelect={() => void act(item.id, () => cancelTeamQueueItem(team.id, item.id), "Item cancelled")}
                          >
                            Cancel item
                          </DropdownMenuItem>
                        ) : null}
                      </DropdownMenuContent>
                    </DropdownMenu>
                  ) : null}
                </div>
              </li>
            ))}
          </ul>
        )}
      </Card>

      <Card>
        <CardHeader>
          <CardTitle as="h2">Add work</CardTitle>
        </CardHeader>
        {!canRun.allowed ? (
          <CardContent>
            {canRun.loading ? null : (
              <p className="text-[13px] text-muted-foreground">{canRun.reason("add work to a team's queue")}</p>
            )}
          </CardContent>
        ) : (
        <CardContent className="space-y-3">
          <Field label="Items" htmlFor="queue-items" hint="One item per line. The key names the work, such as an issue; add | and a repository to run it there. A key already queued is skipped.">
            <Textarea
              id="queue-items"
              className="min-h-28 font-mono text-base md:text-xs"
              spellCheck={false}
              value={text}
              onChange={(event) => setText(event.target.value)}
              placeholder={"For example:\nacme/app#12|acme/app\nacme/app#13"}
            />
          </Field>
          <Button
            size="sm"
            variant="outline"
            className="w-full"
            onClick={() => void add()}
            loading={busy === "add"}
            disabled={!text.trim() || Boolean(busy)}
          >
            <Plus /> Add to queue
          </Button>
        </CardContent>
        )}
      </Card>
      <QueueRecovery teamId={team.id} item={recovering} onClose={() => setRecovering(null)} onChanged={() => void refresh()} />
    </div>
  );
}
