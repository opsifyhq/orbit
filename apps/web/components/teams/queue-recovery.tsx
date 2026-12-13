"use client";

import { useState } from "react";
import Link from "next/link";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { RotateCw } from "lucide-react";
import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { DescriptionList } from "@/components/ui/description-list";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Field } from "@/components/ui/field";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";
import { syncView } from "@/lib/issue-sync";
import {
  actionLabel,
  branchState,
  canRefresh,
  confirmLabel,
  earlierClosure,
  holdText,
  hostWords,
  needsReason,
  noRequests,
  offered,
  readWords,
  reasonExample,
  resolutionLabel,
  shortSha,
  unavailable,
  writeLabel,
  type RecoveryActionState,
  type RecoveryView,
} from "@/lib/recovery";
import {
  getQueueRecovery,
  refreshQueueRecovery,
  requeueTeamQueueItem,
  resolveQueueRecovery,
  retryIssueSync,
  retryTeamQueueItem,
  runTeamQueueItem,
} from "@/lib/teams";
import { relativeTime } from "@/lib/utils";

type Action = RecoveryActionState["action"];

const SECTION = "space-y-2";
const HEADING = "text-[13px] font-semibold";

/**
 * What ORBIT recorded about a queue item's last attempt, what its code host (GitHub or
 * GitLab) held at the last read, and the actions that apply now. Every sentence uses
 * that code host's own words. Every action goes through the API, which
 * decides again; nothing here starts work on its own.
 */
export function QueueRecovery({
  teamId,
  item,
  onClose,
  onChanged,
}: {
  teamId: string;
  item: { id: string; externalKey: string; recoveryHold?: string | null } | null;
  onClose: () => void;
  /** The item changed: the queue should be read again. */
  onChanged: () => void;
}) {
  return (
    <Dialog open={Boolean(item)} onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent className="max-w-2xl">
        {item ? <Body teamId={teamId} item={item} onClose={onClose} onChanged={onChanged} /> : null}
      </DialogContent>
    </Dialog>
  );
}

function Body({
  teamId,
  item,
  onClose,
  onChanged,
}: {
  teamId: string;
  item: { id: string; externalKey: string; recoveryHold?: string | null };
  onClose: () => void;
  onChanged: () => void;
}) {
  const queryClient = useQueryClient();
  const key = ["queue-recovery", teamId, item.id];
  const recovery = useQuery({ queryKey: key, queryFn: () => getQueueRecovery(teamId, item.id) });
  const [chosen, setChosen] = useState<Action | null>(null);
  const [reason, setReason] = useState("");
  const [refused, setRefused] = useState<string | null>(null);

  const perform = useMutation({
    mutationFn: async (action: Action): Promise<RecoveryView | null> => {
      const view = recovery.data;
      switch (action) {
        case "refresh":
          return refreshQueueRecovery(teamId, item.id);
        case "reconcile":
          return resolveQueueRecovery(teamId, item.id, "reconciled", reason.trim());
        case "resolve_absence":
          return resolveQueueRecovery(teamId, item.id, "absence", reason.trim());
        case "close":
          return resolveQueueRecovery(teamId, item.id, "closed", reason.trim());
        case "sync":
          if (view?.runId) await retryIssueSync(view.runId);
          return getQueueRecovery(teamId, item.id);
        case "run":
          await runTeamQueueItem(teamId, item.id);
          return null;
        case "retry":
          await retryTeamQueueItem(teamId, item.id);
          return null;
        case "requeue":
          await requeueTeamQueueItem(teamId, item.id);
          return null;
      }
    },
    onMutate: () => setRefused(null),
    onSuccess: (view, action) => {
      if (action !== "refresh") onChanged();
      if (!view) {
        toast.success(action === "run" ? "Run started" : action === "retry" ? "Queued for retry" : "Requeued");
        onClose();
        return;
      }
      queryClient.setQueryData(key, view);
      setChosen(null);
      setReason("");
      if (action === "refresh") toast.success(`${hostWords(view.provider).name} read again`);
      else if (needsReason(action)) toast.success("Resolution recorded");
      else toast.success("Issue update requested");
    },
    // The refusal stays on screen: it says what the code host holds and what to do about it.
    onError: (error) => setRefused(errorMessage(error)),
  });

  const view = recovery.data;
  // The row's hold is as old as the queue list; the view's is what the server says now.
  const hold = view ? view.hold : item.recoveryHold;
  return (
    <>
      <DialogHeader>
        <DialogTitle>
          {hold === "operator_closed" ? "Closed attempt of" : hold ? "Recover" : "Runs of"} {item.externalKey}
        </DialogTitle>
        <DialogDescription>
          {view
            ? (holdText(view.hold, view.provider) ?? "Nothing of the last attempt is unresolved. This is what was recorded.")
            : "What the last attempt recorded."}
        </DialogDescription>
      </DialogHeader>
      {recovery.isLoading ? (
        <div className="space-y-2" aria-busy>
          <Skeleton className="h-5 w-2/3" />
          <Skeleton className="h-24 w-full" />
        </div>
      ) : recovery.isError || !view ? (
        <Callout tone="danger" title="The recovery details could not be loaded">
          {errorMessage(recovery.error)}
        </Callout>
      ) : (
        <div className="min-w-0 space-y-5">
          <Recorded view={view} />
          {view.provider ? (
            <Remote
              view={view}
              reading={perform.isPending && perform.variables === "refresh"}
              busy={perform.isPending}
              refused={perform.variables === "refresh" ? refused : null}
              onRead={() => perform.mutate("refresh")}
            />
          ) : null}
          {view.resolution ? (
            <section className={SECTION} aria-label="Resolution">
              <h3 className={HEADING}>Resolution</h3>
              <p className="break-words text-[13px]">
                <span className="font-medium">{resolutionLabel(view.resolution.kind, view.provider)}</span>
                {`, ${relativeTime(view.resolution.createdAt)}. `}
                <span className="text-muted-foreground">Reason: {view.resolution.reason}</span>
              </p>
              {earlierClosure(view.resolution) ? (
                <p className="break-words text-[13px] text-muted-foreground">
                  Closed by an operator before that, without a verification. Reason: {earlierClosure(view.resolution)!.reason}
                </p>
              ) : null}
            </section>
          ) : null}
          <Actions
            view={view}
            chosen={chosen}
            reason={reason}
            pending={perform.isPending ? (perform.variables ?? null) : null}
            refused={perform.variables === "refresh" ? null : refused}
            onChoose={(action) => {
              setRefused(null);
              setReason("");
              if (needsReason(action)) setChosen(action);
              else perform.mutate(action);
            }}
            onReason={setReason}
            onCancel={() => {
              setChosen(null);
              setRefused(null);
            }}
            onConfirm={() => chosen && perform.mutate(chosen)}
          />
          {view.attempts.length > 1 ? (
            <section className={SECTION} aria-label="Attempts">
              <h3 className={HEADING}>Runs of this item</h3>
              <ul className="divide-y rounded-md border text-[13px]">
                {view.attempts.map((attempt) => (
                  <li key={attempt.runId} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2">
                    <Link className="font-medium underline-offset-2 hover:underline" href={`/agent-teams/runs/${attempt.runId}`}>
                      Run {attempt.number}
                    </Link>
                    <span className="text-muted-foreground">
                      {attempt.delivery ?? attempt.status}, {relativeTime(attempt.createdAt)}
                    </span>
                    {attempt.resolution ? <Badge variant="outline">{resolutionLabel(attempt.resolution, view.provider)}</Badge> : null}
                  </li>
                ))}
              </ul>
            </section>
          ) : null}
        </div>
      )}
    </>
  );
}

function Recorded({ view }: { view: RecoveryView }) {
  const attempt = view.attempts.find((entry) => entry.runId === view.runId);
  const host = hostWords(view.provider);
  const write = (entry: NonNullable<RecoveryView["lastConfirmed"]>) =>
    `${writeLabel(entry.capability)} to ${entry.branch}${entry.pull ? `, ${host.request} ${host.mark}${entry.pull}` : ""}${
      entry.sha ? ` at ${shortSha(entry.sha)}` : ""
    }, ${relativeTime(entry.at)}`;
  return (
    <section className={SECTION} aria-label="What ORBIT recorded">
      <h3 className={HEADING}>What ORBIT recorded</h3>
      <DescriptionList
        items={[
          view.runId && {
            label: "Attempt",
            value: (
              <Link className="underline-offset-2 hover:underline" href={`/agent-teams/runs/${view.runId}`}>
                {attempt ? `Run ${attempt.number} of ${view.attempts.length} for this item` : "Open run"}
              </Link>
            ),
          },
          view.delivery && { label: "Result", value: view.deliveryReason ? `${view.delivery}: ${view.deliveryReason}` : view.delivery },
          { label: "Last confirmed write", value: view.lastConfirmed ? write(view.lastConfirmed) : "None" },
          view.unconfirmed.length > 0 && {
            label: "Without an answer",
            value: (
              <ul className="space-y-0.5">
                {view.unconfirmed.map((entry, index) => (
                  <li key={index}>{write(entry)}</li>
                ))}
              </ul>
            ),
          },
          view.unrecordedWrites > 0 && {
            label: "Approved without a record",
            value: `${view.unrecordedWrites} ${view.unrecordedWrites === 1 ? "write" : "writes"}. The worker recorded neither a branch nor a ${host.request}, so ORBIT does not know what was written.`,
          },
          view.expectedSha && { label: "Commit pushed", value: view.expectedSha, mono: true },
        ]}
      />
    </section>
  );
}

function Remote({
  view,
  reading,
  busy,
  refused,
  onRead,
}: {
  view: RecoveryView;
  reading: boolean;
  busy: boolean;
  refused: string | null;
  onRead: () => void;
}) {
  const refresh = canRefresh(view);
  const sync = view.sync.filter((operation) => operation.state !== "synchronized");
  const host = hostWords(view.provider);
  return (
    <section className={SECTION} aria-label={`What ${host.name} holds`}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className={HEADING}>
          What {host.name} holds
          <span className="font-normal text-muted-foreground">
            {view.checkedAt ? `, read ${relativeTime(view.checkedAt)}` : ", not read yet"}
          </span>
        </h3>
        {refresh?.allowed ? (
          <Button size="sm" variant="outline" loading={reading} disabled={busy} onClick={onRead}>
            <RotateCw /> {actionLabel("refresh", view.provider)}
          </Button>
        ) : null}
      </div>
      {refresh && !refresh.allowed ? <p className="break-words text-[13px] text-muted-foreground">{refresh.detail}</p> : null}
      {refused ? (
        <Callout tone="danger" title={`${host.name} was not read`}>
          {refused}
        </Callout>
      ) : null}
      <DescriptionList
        items={[
          view.repository && { label: "Repository", value: view.repository, mono: true },
          view.issue != null && { label: "Issue", value: `#${view.issue}` },
          view.branch && { label: "Branch", value: view.branch, mono: true },
          branchState(view) && { label: "Branch head", value: branchState(view) },
          view.verification && {
            label: "Comparison",
            value: view.verificationReason
              ? `${readWords(view.verification, view.provider)}. ${view.verificationReason}`
              : readWords(view.verification, view.provider),
          },
          {
            label: "Source issue",
            value: view.sync.length === 0 ? "No update planned" : sync.length === 0 ? "Shows this result" : sync.map((operation) => syncView(operation.state)?.label ?? operation.state).join(", "),
          },
        ]}
      />
      <div className="space-y-1">
        <p className="text-[13px] text-muted-foreground">{host.Request}s of the branch, open and closed</p>
        {view.pulls.length === 0 ? (
          <p className="text-[13px]">{noRequests(view)}</p>
        ) : (
          <ul className="divide-y rounded-md border text-[13px]">
            {view.pulls.map((pull) => (
              <li key={pull.number} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2">
                {pull.url ? (
                  <a className="font-medium underline-offset-2 hover:underline" href={pull.url} target="_blank" rel="noreferrer noopener">
                    {host.mark}
                    {pull.number}
                  </a>
                ) : (
                  <span className="font-medium">
                    {host.mark}
                    {pull.number}
                  </span>
                )}
                <Badge variant={pull.state === "open" ? "success" : "outline"}>{pull.state}</Badge>
                <span className="break-all font-mono text-xs text-muted-foreground">
                  {pull.head} into {pull.base} at {shortSha(pull.sha)}
                </span>
              </li>
            ))}
          </ul>
        )}
      </div>
      {view.links.length > 0 ? (
        <ul className="flex flex-wrap gap-x-4 gap-y-1 text-[13px]">
          {view.links.map((link) => (
            <li key={link.url}>
              <a className="underline underline-offset-2" href={link.url} target="_blank" rel="noreferrer noopener">
                {link.label}
              </a>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}

function Actions({
  view,
  chosen,
  reason,
  pending,
  refused,
  onChoose,
  onReason,
  onCancel,
  onConfirm,
}: {
  view: RecoveryView;
  chosen: Action | null;
  reason: string;
  pending: Action | null;
  /** Why the last action was refused. Shown beside the action, where the operator is. */
  refused: string | null;
  onChoose: (action: Action) => void;
  onReason: (value: string) => void;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const available = offered(view);
  const rest = unavailable(view);
  const selected = available.find((action) => action.action === chosen);
  return (
    <section className={SECTION} aria-label="What you can do">
      <h3 className={HEADING}>What you can do</h3>
      {refused ? (
        <Callout tone="danger" title="Nothing was changed">
          {refused}
        </Callout>
      ) : null}
      {selected ? (
        <form
          className="space-y-3 rounded-md border p-3"
          onSubmit={(event) => {
            event.preventDefault();
            if (reason.trim()) onConfirm();
          }}
        >
          <p className="text-[13px]">
            <span className="font-medium">{actionLabel(selected.action, view.provider)}.</span>{" "}
            <span className="text-muted-foreground">{selected.detail}</span>
          </p>
          <Field label="Reason" hint="Stored with your name in the audit log and shown with this attempt.">
            <Textarea
              autoFocus
              rows={2}
              maxLength={500}
              value={reason}
              onChange={(event) => onReason(event.target.value)}
              placeholder={reasonExample(selected.action, view.provider)}
            />
          </Field>
          <div className="flex flex-wrap justify-end gap-2">
            <Button type="button" variant="ghost" size="sm" onClick={onCancel} disabled={Boolean(pending)}>
              Back
            </Button>
            <Button type="submit" size="sm" loading={pending === selected.action} disabled={!reason.trim() || Boolean(pending)}>
              {confirmLabel(selected.action, view.provider)}
            </Button>
          </div>
        </form>
      ) : available.length === 0 ? (
        <p className="text-[13px] text-muted-foreground">Nothing applies right now.</p>
      ) : (
        <ul className="divide-y rounded-md border">
          {available.map((action) => (
            <li key={action.action} className="flex flex-col gap-2 px-3 py-2.5 sm:flex-row sm:items-center sm:gap-3">
              <p className="min-w-0 flex-1 break-words text-[13px] text-muted-foreground">{action.detail}</p>
              <Button
                size="sm"
                variant="outline"
                className="shrink-0 self-start sm:self-auto"
                loading={pending === action.action}
                disabled={Boolean(pending)}
                onClick={() => onChoose(action.action)}
              >
                {actionLabel(action.action, view.provider)}
              </Button>
            </li>
          ))}
        </ul>
      )}
      {!selected && rest.length > 0 ? (
        <dl className="space-y-1 text-[13px] text-muted-foreground">
          {rest.map((action) => (
            <div key={action.action} className="flex flex-col gap-x-2 sm:flex-row">
              <dt className="shrink-0 font-medium sm:w-44">{actionLabel(action.action, view.provider)} is not available</dt>
              <dd className="min-w-0 break-words">{action.detail}</dd>
            </div>
          ))}
        </dl>
      ) : null}
    </section>
  );
}
