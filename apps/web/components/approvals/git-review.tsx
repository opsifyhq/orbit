"use client";

import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { errorMessage } from "@orbit/api-client";

import { Badge } from "@/components/ui/badge";
import { Callout } from "@/components/ui/callout";
import { CheckboxField } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { VisibleText } from "@/components/ui/visible-text";
import { api } from "@/lib/api";
import {
  checkView,
  decisionSentence,
  fileGap,
  isGenerated,
  modeChange,
  patchRows,
  reviewGaps,
  totalsLine,
  visibleText,
  type ApprovalReview,
  type ReviewFile,
} from "@/lib/git-review";
import { queryKeys, unwrap } from "@/lib/queries";
import { cn, relativeTime } from "@/lib/utils";

/** What the approval itself says about the proposal; enough for the checkout procedure. */
export type GitReviewFallback = {
  tree: boolean;
  oid: string;
  repository: string;
  branch: string;
  baseSha: string;
};

/**
 * The review of one request. Its state (still current, checks, used) is polled without
 * the diff; the diff never changes for a request and is fetched once.
 */
export function useApprovalReview(approvalId: string) {
  const load = async (evidence: boolean) =>
    unwrap(
      await api.GET("/api/v1/approvals/{approval_id}/review", {
        params: { path: { approval_id: approvalId }, query: { evidence } },
      }),
    );
  const state = useQuery<ApprovalReview>({
    // Under the approvals prefix, so a decision anywhere refreshes it.
    queryKey: [...queryKeys.approvalLists, "review", approvalId],
    queryFn: () => load(false),
    // Checks arrive and policy can change while the request waits.
    refetchInterval: 15_000,
  });
  const diff = useQuery<ApprovalReview>({
    queryKey: ["approval-evidence", approvalId],
    queryFn: () => load(true),
    staleTime: Infinity,
  });
  const data = state.data && diff.data ? { ...state.data, evidence: diff.data.evidence } : undefined;
  return {
    data,
    isLoading: state.isLoading || diff.isLoading,
    error: state.error ?? diff.error,
  };
}

/**
 * The review of one proposed Git change on GitHub or GitLab: what approving does, the resolved target, the
 * checks for exactly this revision, every changed file, and the confirmation. `onConfirm`
 * receives the reviewed object ID once the reviewer has confirmed it, else null.
 */
export function GitReview({
  approvalId,
  fallback,
  onConfirm,
}: {
  approvalId: string;
  fallback: GitReviewFallback;
  onConfirm: (oid: string | null) => void;
}) {
  const query = useApprovalReview(approvalId);
  const review = query.data;
  const [read, setRead] = useState(false);
  const [typed, setTyped] = useState("");
  const gaps = review ? reviewGaps(review) : [];
  const stale = review?.staleReason ?? null;
  const inApp = Boolean(review) && gaps.length === 0;
  const confirmed = stale ? null : inApp ? (read ? fallback.oid : null) : typed.trim() === fallback.oid ? fallback.oid : null;
  useEffect(() => {
    onConfirm(confirmed);
    // The parent's callback identity changes every render; the value is what matters.
  }, [confirmed]);

  if (query.isLoading) return <Skeleton className="h-40 rounded-lg" />;
  const kind = fallback.tree ? "tree" : "commit";

  return (
    <section aria-label="Proposed change" className="min-w-0 space-y-4 text-sm">
      {review ? (
        <>
          <p><VisibleText>{decisionSentence(review)}</VisibleText></p>
          {stale ? (
            <Callout tone="danger" title="This request can no longer be approved">
              The run, its policy, the connection or the target changed after the agent asked: {stale}. Reject
              it; the agent has to ask again.
            </Callout>
          ) : null}
          <Facts review={review} />
          <Checks review={review} />
          <Files review={review} />
        </>
      ) : (
        <Callout tone="warning" title="The change could not be loaded">
          {query.error ? errorMessage(query.error) : "The review is unavailable."} You can still review it
          in a checkout.
        </Callout>
      )}

      {stale ? null : inApp && review ? (
        <CheckboxField
          checked={read}
          onChange={(event) => setRead(event.target.checked)}
          title={`I read the whole change: ${totalsLine(review.evidence?.files ?? [])}`}
          description={
            <>
              Approving confirms {kind}{" "}
              <code className="break-all font-mono text-xs">{fallback.oid}</code>. If the agent changes
              anything, this request is withdrawn and a new one appears.
            </>
          }
        />
      ) : (
        <div className="space-y-3 [overflow-wrap:anywhere]">
          {review ? (
            <Callout tone="warning" title="This change is not shown in full here">
              <ul className="list-disc space-y-0.5 pl-4">
                {gaps.slice(0, 8).map((gap) => (
                  <li key={gap}><VisibleText>{gap}</VisibleText></li>
                ))}
                {gaps.length > 8 ? <li>{gaps.length - 8} more files are not shown in full.</li> : null}
              </ul>
            </Callout>
          ) : null}
          <p>
            Inspect the complete change for <strong>{fallback.repository}</strong> on {fallback.branch} in an
            authorized checkout containing both objects. Reject if you cannot inspect the full change.
          </p>
          <code className="block whitespace-pre-wrap rounded-md bg-subtle p-3 font-mono text-xs">
            git --no-replace-objects diff --no-ext-diff --no-textconv --binary {fallback.baseSha} {fallback.oid} --
          </code>
          <label className="block">
            Confirm the {kind} SHA you inspected
            <Input
              value={typed}
              onChange={(event) => setTyped(event.target.value)}
              autoComplete="off"
              spellCheck={false}
              className="mt-1 font-mono"
            />
          </label>
        </div>
      )}
    </section>
  );
}

function Facts({ review }: { review: ApprovalReview }) {
  const files = review.evidence?.files;
  // A combined delivery names its branches as the request it opens does.
  const request =
    review.operation !== "repo.deliver"
      ? review.operation
      : review.codeHost === "gitlab"
        ? "merge_requests.create"
        : "pulls.create";
  const rows: Array<[string, React.ReactNode]> = [
    review.codeHost === "gitlab"
      ? ["Project", <>
          {review.repository}
          {review.repositoryId ? <span className="text-muted-foreground"> · project {review.repositoryId}</span> : null}
          {review.instance ? <span className="text-muted-foreground"> on {review.instance}</span> : null}
        </>]
      : ["Repository", review.repository],
    [
      "Source issue",
      review.sourceIssue ? `${review.sourceIssue.repository}#${review.sourceIssue.number}` : "None; this run did not come from an issue queue",
    ],
    [
      request === "pulls.create"
        ? "Head branch"
        : request === "merge_requests.create"
          ? "Source branch"
          : "Branch",
      review.branch,
    ],
    [
      request === "merge_requests.create" ? "Target branch" : "Base",
      <>{review.base} at <Oid value={review.baseSha} /></>,
    ],
    review.operation === "repo.commit"
      ? ["Staged tree", <>
          <Oid value={review.tree} /> on top of <Oid value={review.head} />
        </>]
      : ["Commit", <Oid value={review.head} />],
    [
      "Changes",
      files ? totalsLine(files, review.evidence?.filesOmitted ?? 0) : "Not supplied by the worker",
    ],
    [
      "Asked by",
      review.requestedBy ? `${review.agentName}, in a run started by ${review.requestedBy}` : review.agentName,
    ],
  ];
  return (
    <dl className="grid gap-x-4 gap-y-1.5 text-[13px] sm:grid-cols-[7rem_minmax(0,1fr)]">
      {rows.map(([label, value]) => (
        <div key={label} className="contents">
          <dt className="text-muted-foreground">{label}</dt>
          <dd className="break-words">{typeof value === "string" ? <VisibleText>{value}</VisibleText> : value}</dd>
        </div>
      ))}
    </dl>
  );
}

function Oid({ value }: { value: string }) {
  return <code className="break-all font-mono text-xs">{value}</code>;
}

function Checks({ review }: { review: ApprovalReview }) {
  const { checks } = review;
  return (
    <div className="space-y-1.5">
      <p className="text-[13px] font-medium">Required checks</p>
      {checks.policy === "unavailable" ? (
        <p className="text-[13px] text-warning">
          The run&apos;s check policy could not be read, so it is unknown which checks this change needs.
        </p>
      ) : checks.policy === "none" ? (
        <p className="text-[13px] text-muted-foreground">
          This run has no required checks, so ORBIT ran nothing against this change.
        </p>
      ) : (
        <>
          {checks.applicable ? null : (
            <p className="text-[13px] text-muted-foreground">
              Checks are recorded for a commit. This commit does not exist until you approve, so nothing
              below vouches for it yet
              {review.operation === "repo.deliver" ? "." : "; the push request shows the results for the commit itself."}
            </p>
          )}
          <ul className="space-y-1.5">
            {checks.items.map((check) => {
              const view = checkView(check);
              return (
                <li key={check.check} className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5 text-[13px]">
                  <Badge variant={view.tone}>{view.label}</Badge>
                  <code className="break-all font-mono text-xs">
                    <VisibleText>{check.command ? check.command.join(" ") : check.check}</VisibleText>
                  </code>
                  <span className="text-muted-foreground">
                    {view.detail}
                    {check.finishedAt ? `, finished ${relativeTime(check.finishedAt)}` : ""}
                  </span>
                </li>
              );
            })}
          </ul>
        </>
      )}
    </div>
  );
}

function Files({ review }: { review: ApprovalReview }) {
  const evidence = review.evidence;
  if (!evidence) {
    return (
      <Callout tone="warning" title="No diff from the worker">
        The worker that holds this change did not supply its content: it may run an older version, or
        the commits are not in its checkout. The object IDs above are still exact.
      </Callout>
    );
  }
  const folded = evidence.files.filter((file) => isGenerated(file.path)).length;
  return (
    <div className="space-y-1.5">
      <p className="text-[13px] font-medium">
        Changed files{" "}
        <span className="font-normal text-muted-foreground">
          {totalsLine(evidence.files, evidence.filesOmitted ?? 0)}
          {folded ? `; ${folded} generated, folded` : ""}
        </span>
      </p>
      <ul className="space-y-2">
        {evidence.files.map((file) => (
          <FileDiff key={file.path} file={file} />
        ))}
      </ul>
    </div>
  );
}

const CHANGE = {
  added: { label: "Added", variant: "success" },
  modified: { label: "Changed", variant: "secondary" },
  deleted: { label: "Deleted", variant: "destructive" },
} as const;

function FileDiff({ file }: { file: ReviewFile }) {
  const rows = file.patch ? patchRows(file.patch) : [];
  const generated = isGenerated(file.path);
  const [open, setOpen] = useState(!generated && rows.length <= 400);
  const gap = fileGap(file);
  const mode = modeChange(file);
  const hidden = rows.reduce((sum, row) => sum + row.hidden, 0);
  const change = CHANGE[file.change];
  // A file name can carry invisible or text-reordering characters too.
  const name = visibleText(file.path).text;
  const source = file.sameContentAs ? visibleText(file.sameContentAs).text : null;
  const notes = [
    source ? `Same content as ${source}, which this change removes: a move or rename.` : null,
    mode ? `File mode: ${mode}.` : null,
    file.kind === "symlink" ? "Symbolic link; the lines are its target." : null,
    file.kind === "submodule" ? `Submodule pointer ${file.oldId ?? "none"} → ${file.newId ?? "none"}.` : null,
    generated ? "Looks generated (by its path), so it starts folded. It is part of the change." : null,
    hidden
      ? `${hidden} invisible or text-reordering ${hidden === 1 ? "character is" : "characters are"} written out as ⟨U+…⟩.`
      : null,
    file.change === "deleted" && !file.patch ? "The file is removed." : null,
    file.patch === "" ? "The content is unchanged." : null,
  ].filter((note) => note !== null);
  return (
    <li className="overflow-hidden rounded-lg border bg-card">
      <details open={open} onToggle={(event) => setOpen(event.currentTarget.open)}>
        <summary className="flex min-h-10 cursor-pointer flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2 hover:bg-muted/50">
          <Badge variant={change.variant}>{change.label}</Badge>
          <span className="min-w-0 flex-1 basis-40 break-all font-mono text-xs"><VisibleText>{file.path}</VisibleText></span>
          {gap ? <Badge variant="warning">Not shown in full</Badge> : null}
          <span className="tabular text-xs text-muted-foreground">
            {typeof file.additions === "number" ? (
              <>
                <span className="text-success">+{file.additions}</span>{" "}
                <span className="text-destructive">−{file.deletions}</span>
              </>
            ) : (
              "no line counts"
            )}
          </span>
        </summary>
        {open ? (
          <div className="border-t">
            {notes.length || gap ? (
              <div className="space-y-1 px-3 py-2 text-[13px] text-muted-foreground">
                {gap ? <p className="text-warning">{gap}</p> : null}
                {notes.map((note) => (
                  <p key={note}><VisibleText>{note}</VisibleText></p>
                ))}
              </div>
            ) : null}
            {rows.length ? (
              <div
                role="group"
                aria-label={`Changes in ${name}`}
                tabIndex={0}
                className="max-h-[32rem] overflow-auto border-t bg-subtle font-mono text-xs leading-relaxed"
              >
                <div className="min-w-max">
                  {rows.map((row, index) => (
                    <div
                      key={index}
                      className={cn(
                        "flex",
                        row.kind === "add" && "bg-success/10",
                        row.kind === "del" && "bg-destructive/10",
                        (row.kind === "hunk" || row.kind === "note") && "text-muted-foreground",
                      )}
                    >
                      <span className="hidden w-10 shrink-0 select-none pr-2 text-right text-muted-foreground sm:block">
                        {row.oldLine ?? ""}
                      </span>
                      <span className="hidden w-10 shrink-0 select-none pr-2 text-right text-muted-foreground sm:block">
                        {row.newLine ?? ""}
                      </span>
                      <span className="w-5 shrink-0 select-none text-center">
                        {row.kind === "add" ? "+" : row.kind === "del" ? "−" : ""}
                      </span>
                      <span className="whitespace-pre pr-3"><VisibleText>{row.text}</VisibleText></span>
                    </div>
                  ))}
                </div>
              </div>
            ) : null}
          </div>
        ) : null}
      </details>
    </li>
  );
}
