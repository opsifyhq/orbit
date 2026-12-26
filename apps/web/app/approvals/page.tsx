"use client";

import Link from "next/link";
import { useEffect, useMemo, useRef, useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { ArrowUpRight, Check, ShieldCheck, X } from "lucide-react";
import { toast } from "sonner";

import { ActionNotice } from "@/components/action-notice";
import { RoleGate, useCan } from "@/components/role-gate";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { Card } from "@/components/ui/card";
import { EmptyState } from "@/components/ui/empty-state";
import { PageHeader } from "@/components/ui/page-header";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { api } from "@/lib/api";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Field } from "@/components/ui/field";
import { Textarea } from "@/components/ui/textarea";
import { VisibleText } from "@/components/ui/visible-text";
import { approvalTitle, gitReview } from "@/lib/approval-arguments";
import { whoDecides } from "@/lib/role-can";
import { endedEarly } from "@/lib/git-review";
import { approvedButFailed } from "@/lib/run-view";
import { APPROVALS_PAGE_LIMIT, queryKeys, unwrap, useApprovals } from "@/lib/queries";
import { errorStatus } from "@/lib/http";
import { errorMessage } from "@orbit/api-client";
import { formatDateTime, relativeTime, titleCase } from "@/lib/utils";
import { effectLabel } from "@/lib/presentation";
import type { ApprovalWithExecution } from "@/lib/types";
import { ActionSubject, ApprovalDetails } from "@/components/approvals/approval-details";
import { GitReview } from "@/components/approvals/git-review";

type ApprovalDecision = "approved" | "rejected";

/**
 * The approval list, pending and decided, is only served to a role that decides approvals.
 * Anyone else reads who can, in place of a load error (#950 U7).
 */
export default function ApprovalsPage() {
  const can = useCan("approvals:decide");
  if (can.allowed) return <ApprovalsQueue />;
  return (
    <div className="space-y-6">
      <PageHeader
        title="Approvals"
        description="When an agent wants to change something outside ORBIT, it stops and asks here."
      />
      <RoleGate permission="approvals:decide" action="see or decide approvals">
        {null}
      </RoleGate>
    </div>
  );
}

function ApprovalsQueue() {
  const pending = useApprovals("pending", { limit: APPROVALS_PAGE_LIMIT });
  // Decisions are requested on their own, so a long pending queue cannot crowd them out.
  // History only changes when someone decides; it does not need the pending list's pace.
  const decided = useApprovals("decided", { refetchInterval: 30_000, limit: 30 });
  const queryClient = useQueryClient();
  // One entry per approval being decided: each card owns its own in-flight state, so
  // deciding a second card cannot re-enable the first while its request is still out.
  const [deciding, setDeciding] = useState<Record<string, ApprovalDecision>>({});

  // A card that was just decided keeps its place for a moment, so the next card's buttons
  // do not slide under a cursor that is still where Approve or Reject was.
  const [settled, setSettled] = useState<
    Record<string, { approval: ApprovalWithExecution; decision: ApprovalDecision | "gone"; index: number }>
  >({});
  // A decision that was not recorded (no connection, a server error, not allowed): the
  // card stays as it was and says so until the next try or a dismissal.
  const [failed, setFailed] = useState<Record<string, string>>({});
  const clearFailed = (approvalId: string) =>
    setFailed((current) => {
      if (!(approvalId in current)) return current;
      const next = { ...current };
      delete next[approvalId];
      return next;
    });
  const settleTimers = useRef<Record<string, number>>({});
  useEffect(() => {
    const timers = settleTimers.current;
    return () => Object.values(timers).forEach((timer) => window.clearTimeout(timer));
  }, []);
  /** The request a person is about to decide, and which way. */
  const [asking, setAsking] = useState<{
    approval: ApprovalWithExecution;
    decision: ApprovalDecision;
    comment?: string;
  } | null>(null);
  const [opened, setOpened] = useState<ApprovalWithExecution | null>(null);

  const cards = useMemo(() => {
    const list: Array<{ approval: ApprovalWithExecution; decision?: ApprovalDecision | "gone" }> = (
      pending.data ?? []
    )
      .filter((approval) => !(approval.id in settled))
      .map((approval) => ({ approval }));
    for (const item of Object.values(settled).sort((a, b) => a.index - b.index)) {
      list.splice(Math.min(item.index, list.length), 0, { approval: item.approval, decision: item.decision });
    }
    return list;
  }, [pending.data, settled]);

  const history = useMemo(
    () => (decided.data ?? []).filter((item) => item.status !== "pending"),
    [decided.data],
  );
  const pendingCapped = (pending.data?.length ?? 0) >= APPROVALS_PAGE_LIMIT;

  // "Review change" on a run links to one card. The browser cannot find it by itself: the
  // cards are drawn after the list has loaded.
  const lookedForLink = useRef(false);
  const [linkMissing, setLinkMissing] = useState(false);
  useEffect(() => {
    if (lookedForLink.current || !pending.data) return;
    const id = window.location.hash.slice(1);
    const card = id.startsWith("approval-") ? document.getElementById(id) : null;
    // A list kept from before may lack it: wait for the new one.
    if (id.startsWith("approval-") && !card && pending.isFetching) return;
    lookedForLink.current = true;
    if (card) {
      card.scrollIntoView({ block: "start" });
      card.focus({ preventScroll: true });
    } else if (id.startsWith("approval-")) {
      setLinkMissing(true);
    }
  }, [pending.data, pending.isFetching]);

  const decide = useMutation({
    mutationFn: async ({
      approval,
      decision,
      comment,
      note,
    }: {
      approval: ApprovalWithExecution;
      decision: ApprovalDecision;
      /** The object confirmation of a GitHub change approval. */
      comment?: string;
      /** The reviewer's own words. */
      note?: string;
    }) =>
      unwrap(
        await api.POST(
          decision === "approved"
            ? "/api/v1/approvals/{approval_id}/approve"
            : "/api/v1/approvals/{approval_id}/reject",
          {
            params: { path: { approval_id: approval.id } },
            body: { ...(comment ? { comment } : {}), ...(note?.trim() ? { note: note.trim() } : {}) },
          },
        ),
      ),
    onMutate: ({ approval, decision }) => {
      clearFailed(approval.id);
      setDeciding((current) => ({ ...current, [approval.id]: decision }));
    },
    onSuccess: (_, variables) => {
      toast.success(variables.decision === "approved" ? "Approved" : "Rejected");
    },
    onError: (error, { approval }) => {
      if (noLongerWaiting(error)) toast.error(errorMessage(error));
      else setFailed((current) => ({ ...current, [approval.id]: errorMessage(error) }));
    },
    onSettled: (_data, error, variables) => {
      const { approval } = variables;
      // Decided, or refused because it was already decided or had expired (404 or 409):
      // either way the card is about to leave the list. Hold its place first. Any other
      // failure decided nothing, so the card keeps its buttons.
      if (!error || noLongerWaiting(error)) {
        const index = Math.max(0, cards.findIndex((card) => card.approval.id === approval.id));
        const decision = error ? "gone" : variables.decision;
        setSettled((current) => ({ ...current, [approval.id]: { approval, decision, index } }));
        window.clearTimeout(settleTimers.current[approval.id]);
        settleTimers.current[approval.id] = window.setTimeout(() => {
          delete settleTimers.current[approval.id];
          setSettled((current) => {
            const next = { ...current };
            delete next[approval.id];
            return next;
          });
        }, 4000);
      }
      setDeciding((current) => {
        const next = { ...current };
        delete next[variables.approval.id];
        return next;
      });
      // Every approvals list: pending, decided and per-execution.
      void queryClient.invalidateQueries({ queryKey: queryKeys.approvalLists });
      void queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
      void queryClient.invalidateQueries({
        queryKey: queryKeys.execution(variables.approval.executionId),
      });
    },
  });

  return (
    <div className="space-y-7">
      <PageHeader
        title="Approvals"
        description="When an agent wants to change something outside ORBIT, it stops and asks here. You see the exact call before it happens."
      />

      <Section title="Waiting for a decision" count={pending.data?.length}>
        {linkMissing ? (
          <Callout
            tone="info"
            title="The request you opened is not in this list"
            className="mb-3"
            action={
              <Button size="sm" variant="ghost" onClick={() => setLinkMissing(false)}>
                Dismiss
              </Button>
            }
          >
            {pendingCapped
              ? "It was decided or has ended, or it is older than the requests shown here."
              : "It was decided or has ended. Recent decisions are below."}
          </Callout>
        ) : null}
        <StaleNotice what="This list" query={pending} />
        {pending.isLoading ? (
          <Skeleton className="h-40 rounded-xl" />
        ) : pending.isLoadingError ? (
          <LoadError title="Approvals could not be loaded" query={pending} />
        ) : cards.length ? (
          <>
          {pendingCapped ? (
            <Callout
              tone="info"
              title={`Showing the newest ${APPROVALS_PAGE_LIMIT} requests`}
              className="mb-3"
            >
              More approvals are waiting. Older ones appear here as these are decided.
            </Callout>
          ) : null}
          <ul className="space-y-3">
            {cards.map(({ approval, decision }) => (
              <li key={approval.id} id={`approval-${approval.id}`} tabIndex={-1} className="scroll-mb-24 scroll-mt-24 rounded-xl">
                <ApprovalCard
                  approval={approval}
                  pending={approval.id in deciding}
                  pendingDecision={deciding[approval.id]}
                  settled={decision}
                  onApprove={(comment) => setAsking({ approval, decision: "approved", comment })}
                  onReject={() => setAsking({ approval, decision: "rejected" })}
                />
                {failed[approval.id] && !decision ? (
                  <ActionNotice
                    className="mt-2"
                    title="Your decision was not recorded"
                    onDismiss={() => clearFailed(approval.id)}
                  >
                    {failed[approval.id]}
                    <span className="mt-1 block">The request is still waiting.</span>
                  </ActionNotice>
                ) : null}
              </li>
            ))}
          </ul>
          </>
        ) : (
          <EmptyState
            icon={<ShieldCheck />}
            title="Nothing is waiting for you"
            description="An agent that prepares writes for approval pauses here before it changes, posts or sends anything outside ORBIT. A notification can tell you when one waits: choose “Waits for approval” under Notifications."
          />
        )}
      </Section>

      <Section title="Recent decisions">
        <StaleNotice what="This list" query={decided} />
        {decided.isLoading ? (
          <Skeleton className="h-24 rounded-xl" />
        ) : decided.isLoadingError ? (
          <LoadError title="Decisions could not be loaded" query={decided} />
        ) : history.length ? (
          <Card className="overflow-hidden">
            <ul>
              {history.map((approval) => (
                <li
                  key={approval.id}
                  className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 gap-y-1 border-b px-4 py-3 last:border-b-0 sm:grid-cols-[6.5rem_minmax(0,1fr)_auto] sm:px-5"
                >
                  <Badge
                    className="hidden w-fit sm:inline-flex"
                    variant={
                      approval.status === "approved"
                        ? approvedButFailed(approval)
                          ? "warning"
                          : "success"
                        : approval.status === "rejected"
                          ? "destructive"
                          : "outline"
                    }
                  >
                    {endedEarly(approval) ? "Withdrawn" : titleCase(approval.status)}
                  </Badge>
                  <div className="min-w-0">
                    <button
                      type="button"
                      onClick={() => setOpened(approval)}
                      className="block max-w-full truncate text-left text-sm font-medium underline-offset-4 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                      aria-label={`${approvalTitle(approval.requestedAction)}: show what was decided`}
                    >
                      <VisibleText>{approvalTitle(approval.requestedAction)}</VisibleText>
                    </button>
                    <p
                      className="line-clamp-4 break-words text-[13px] text-muted-foreground"
                      title={formatDateTime(approval.decidedAt ?? approval.createdAt)}
                    >
                      <VisibleText>{decisionLine(approval)}</VisibleText>
                    </p>
                  </div>
                  <Link
                    href={`/executions/${approval.executionId}`}
                    className="inline-flex items-center gap-1 text-[13px] font-medium text-primary underline-offset-4 hover:underline"
                  >
                    Run <ArrowUpRight className="h-3.5 w-3.5" />
                  </Link>
                </li>
              ))}
            </ul>
          </Card>
        ) : (
          <p className="text-sm text-muted-foreground">No decisions have been made yet.</p>
        )}
      </Section>

      {asking ? (
        <DecisionDialog
          key={`${asking.approval.id}-${asking.decision}`}
          approval={asking.approval}
          decision={asking.decision}
          onCancel={() => setAsking(null)}
          onConfirm={(note) => {
            decide.mutate({ ...asking, note });
            setAsking(null);
          }}
        />
      ) : null}

      <Dialog open={opened !== null} onOpenChange={(open) => !open && setOpened(null)}>
        {opened ? (
          <DialogContent className="max-w-2xl">
            <DialogHeader>
              <DialogTitle><VisibleText>{approvalTitle(opened.requestedAction)}</VisibleText></DialogTitle>
              <DialogDescription><VisibleText>{decisionLine(opened)}</VisibleText></DialogDescription>
            </DialogHeader>
            <div className="max-h-[60dvh] overflow-y-auto">
              <ApprovalDetails approval={opened} />
            </div>
            <DialogFooter>
              <Button asChild variant="outline">
                <Link href={`/executions/${opened.executionId}`}>Open the run</Link>
              </Button>
              <Button onClick={() => setOpened(null)}>Close</Button>
            </DialogFooter>
          </DialogContent>
        ) : null}
      </Dialog>
    </div>
  );
}

/**
 * The one question before a decision is sent: what, where, and that it cannot be taken
 * back. Focus starts on the note, so neither Enter nor a second click decides by accident.
 */
function DecisionDialog({
  approval,
  decision,
  onCancel,
  onConfirm,
}: {
  approval: ApprovalWithExecution;
  decision: ApprovalDecision;
  onCancel: () => void;
  onConfirm: (note: string) => void;
}) {
  const [note, setNote] = useState("");
  const approving = decision === "approved";
  const action = (approval.requestedAction ?? {}) as { effect?: string; connector?: string };
  // The card's own test for the demo connector: nothing outside ORBIT changes.
  const simulated = action.connector === "mock";
  return (
    <Dialog open onOpenChange={(open) => !open && onCancel()}>
      <DialogContent className="max-w-md">
        <DialogHeader>
          <DialogTitle>{approving ? "Approve this action?" : "Reject this action?"}</DialogTitle>
          <DialogDescription>
            <ActionSubject approval={approval} />
            <span className="mb-2 block">Asked by <VisibleText>{approval.agentName}</VisibleText></span>
            {approving
              ? simulated
                ? "The agent goes ahead straight away. This is simulated: nothing outside ORBIT changes."
                : `The agent goes ahead straight away (${effectLabel(action.effect).toLowerCase()}). This cannot be undone here.`
              : "The agent is told no and carries on without it. This cannot be undone here."}
          </DialogDescription>
        </DialogHeader>
        <Field
          label={approving ? "Note" : "Reason"}
          optional
          hint={approving ? "Kept with your decision in the history." : "Kept in the history, so others know why."}
        >
          <Textarea
            autoFocus
            rows={3}
            value={note}
            onChange={(event) => setNote(event.target.value)}
            maxLength={2000}
          />
        </Field>
        <DialogFooter>
          <Button variant="outline" onClick={onCancel}>
            Cancel
          </Button>
          <Button variant={approving ? "default" : "destructive"} onClick={() => onConfirm(note)}>
            {approving ? <Check /> : <X />} {approving ? "Approve" : "Reject"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function ApprovalCard({
  approval,
  pending,
  pendingDecision,
  settled,
  onApprove,
  onReject,
}: {
  approval: ApprovalWithExecution;
  pending: boolean;
  pendingDecision?: ApprovalDecision;
  /** Just decided: the card stays where it was for a moment, without its buttons. */
  settled?: ApprovalDecision | "gone";
  onApprove: (comment?: string) => void;
  onReject: () => void;
}) {
  const review = gitReview(approval.requestedAction);
  // The object ID the reviewer confirmed, in the web view or by typing it after a checkout.
  const [confirmed, setConfirmed] = useState<string | null>(null);
  const needsReview = review && (review.blocked || confirmed !== review.oid);
  // Past its deadline the platform refuses the action whatever is clicked here.
  const expired = approval.expiresAt ? new Date(approval.expiresAt).getTime() <= Date.now() : false;
  return (
    <Card className="border-warning/40">
      <div className="flex flex-col gap-4 p-4 sm:p-5">
        <div className="min-w-0">
          <p className="break-words text-[15px] font-semibold"><VisibleText>{approvalTitle(approval.requestedAction)}</VisibleText></p>
          <p className="mt-0.5 text-[13px] text-muted-foreground">
            Asked by{" "}
            <Link
              href={`/executions/${approval.executionId}`}
              className="font-medium text-foreground underline-offset-4 hover:underline"
            >
              <VisibleText>{approval.agentName}</VisibleText>
            </Link>
            {approval.teamRunId ? (
              <>
                , a step of{" "}
                <Link
                  href={`/agent-teams/runs/${approval.teamRunId}`}
                  className="font-medium text-foreground underline-offset-4 hover:underline"
                >
                  a team run
                </Link>
                ,
              </>
            ) : null}{" "}
            {relativeTime(approval.createdAt)}
            {approval.expiresAt && !settled ? (
              <>
                .{" "}
                {expired ? (
                  <span className="font-medium text-destructive" title={formatDateTime(approval.expiresAt)}>
                    Expired {relativeTime(approval.expiresAt)}; the action was refused
                  </span>
                ) : (
                  <>
                    <span className="font-medium text-warning" title={formatDateTime(approval.expiresAt)}>
                      Expires {relativeTime(approval.expiresAt)}
                    </span>
                    ; after that the action is refused
                  </>
                )}
              </>
            ) : null}
          </p>
        </div>
        <ApprovalDetails approval={approval} />
        {!approval.canDecide ? null : review?.blocked ? (
          <Callout tone="warning" title="Review unavailable">
            Reject this request and ask the worker for a complete Git proposal.
          </Callout>
        ) : review ? (
          <GitReview approvalId={approval.id} fallback={review} onConfirm={setConfirmed} />
        ) : null}
        {/* On a phone the decision stays in reach while a long request is read. */}
        <div className="flex flex-col gap-3 border-t pt-4 max-sm:sticky max-sm:bottom-14 max-sm:z-10 max-sm:-mx-4 max-sm:-mb-4 max-sm:rounded-b-xl max-sm:bg-card max-sm:px-4 max-sm:pb-4 sm:flex-row sm:items-center sm:justify-between">
          <Link
            href={`/executions/${approval.executionId}`}
            className="inline-flex items-center gap-1 text-[13px] font-medium text-primary underline-offset-4 hover:underline"
          >
            Open the run <ArrowUpRight className="h-3.5 w-3.5" />
          </Link>
          {settled ? (
            <p role="status" className="flex h-9 items-center gap-1.5 text-sm font-medium">
              {settled === "approved" ? (
                <Check className="h-4 w-4 text-success" />
              ) : settled === "rejected" ? (
                <X className="h-4 w-4 text-destructive" />
              ) : null}
              {settled === "approved" ? "Approved" : settled === "rejected" ? "Rejected" : "No longer waiting"}
            </p>
          ) : !approval.canDecide ? (
            <p className="text-[13px] text-muted-foreground sm:max-w-[52ch] sm:text-right">{whoDecides(approval)}</p>
          ) : (
            <div className="flex shrink-0 flex-col gap-1.5 sm:items-end">
              <div className="flex gap-2">
                <Button
                  variant="outline"
                  className="flex-1 text-destructive hover:border-destructive/50 hover:bg-destructive/10 sm:flex-none"
                  onClick={() => onReject()}
                  loading={pending && pendingDecision === "rejected"}
                  disabled={pending || expired}
                >
                  <X /> Reject
                </Button>
                <Button
                  className="flex-1 sm:flex-none"
                  onClick={() => onApprove(review && confirmed ? "reviewed " + confirmed : undefined)}
                  loading={pending && pendingDecision === "approved"}
                  disabled={pending || expired || Boolean(needsReview)}
                >
                  <Check /> Approve
                </Button>
              </div>
              {needsReview && !expired ? (
                <p className="text-[13px] text-muted-foreground">
                  {review?.blocked ? "This request can only be rejected." : "Confirm the change above to approve."}
                </p>
              ) : null}
            </div>
          )}
        </div>
      </div>
    </Card>
  );
}

/** The API answers 404 or 409 when the request was decided, withdrawn or expired meanwhile. */
function noLongerWaiting(error: unknown): boolean {
  const status = errorStatus(error);
  return status === 404 || status === 409;
}

/**
 * "Approved by ana@example.com 2 hours ago · Release bot · “looks safe”". The email may
 * be missing (an API key or a removed member decided): the person is then "a teammate".
 */
function decisionLine(approval: ApprovalWithExecution): string {
  const decider = approval as ApprovalWithExecution & { decidedByEmail?: string | null };
  const when = approval.decidedAt ?? approval.createdAt;
  const decided = approval.status === "approved" || approval.status === "rejected";
  const who = decider.decidedByEmail || (approval.decidedBy ? "a teammate" : null);
  const status = endedEarly(approval) ? "Withdrawn before its deadline" : titleCase(approval.status);
  // "Approved, not confirmed" is one state; who decided follows it.
  const failed = approval.status === "approved" ? approvedButFailed(approval) : null;
  const head = `${status}${failed ? `, ${failed} ·` : ""}${decided && who ? ` by ${who}` : ""}`;
  // A Git change approval's comment is the object confirmation, not the reviewer's words.
  const action = (approval.requestedAction ?? {}) as { proposal?: unknown; consumedAt?: unknown };
  const comment = approval.comment?.trim();
  const words = approval.reviewNote?.trim() || (comment && !/^reviewed [0-9a-f]{40}$/.test(comment) ? comment : "");
  return [
    `${head} ${relativeTime(when)}`,
    approval.agentName,
    approval.status === "approved" && action.proposal
      ? action.consumedAt
        ? "used by the agent"
        : "not used by the agent"
      : null,
    // The full object ID is in the request; the history names enough of it to recognise.
    comment && comment !== words ? comment.slice(0, 21) : null,
    words ? `“${words}”` : null,
  ]
    .filter(Boolean)
    .join(" · ");
}
