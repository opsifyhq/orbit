"use client";

export const dynamic = "force-dynamic";

import Link from "next/link";
import { useState } from "react";
import { useParams } from "next/navigation";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Check, Undo2, X } from "lucide-react";
import { toast } from "sonner";

import { DiffView } from "@/components/changes/diff-view";
import { LoadFailure } from "@/components/load-failure";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { DescriptionList } from "@/components/ui/description-list";
import { Field } from "@/components/ui/field";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";
import { VisibleText } from "@/components/ui/visible-text";
import {
  changeKeys,
  decideProposal,
  resourceHref,
  STATUS_LABEL,
  STATUS_VARIANT,
  useChangeProposal,
  type Decision,
  useChangeReview,
} from "@/lib/changes";
import { queryKeys, useMe } from "@/lib/queries";
import { useCan } from "@/components/role-gate";
import { useResourceTitle } from "@/components/shell/use-resource-title";
import { formatDateTime, relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

const DONE: Record<Decision, string> = {
  approve: "Change approved",
  reject: "Change rejected",
  withdraw: "Change withdrawn",
};

export default function ChangeProposalPage() {
  const params = useParams<{ id: string }>();
  const id = params.id;
  const queryClient = useQueryClient();
  const detail = useChangeProposal(id);
  const [note, setNote] = useState("");
  const me = useMe();
  const review = useChangeReview();
  const mayDecide = useCan("approvals:decide");
  useResourceTitle(detail.data ? `Change to ${detail.data.resourceName}` : null, "Changes");

  const decide = useMutation({
    mutationFn: (decision: Decision) => decideProposal(id, decision, note.trim()),
    onSuccess: async (updated, decision) => {
      toast.success(DONE[decision]);
      setNote("");
      queryClient.setQueryData(changeKeys.detail(id), updated);
      const { resourceType, resourceId } = updated.proposal;
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: changeKeys.lists }),
        queryClient.invalidateQueries({ queryKey: queryKeys.dashboard }),
        ...(resourceType === "agent"
          ? [
              queryClient.invalidateQueries({ queryKey: queryKeys.agent(resourceId) }),
              queryClient.invalidateQueries({ queryKey: queryKeys.agents() }),
            ]
          : // The skill's own page is under the same prefix.
            [queryClient.invalidateQueries({ queryKey: queryKeys.skills })]),
        queryClient.invalidateQueries({ queryKey: ["compare"] }),
        queryClient.invalidateQueries({ queryKey: changeKeys.skillVersions(resourceId) }),
      ]);
    },
    onError: (error) => {
      toast.error(errorMessage(error));
      // A stale or already decided proposal: show its current state.
      void detail.refetch();
    },
  });

  if (detail.isLoading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-96 rounded-xl" />
      </div>
    );
  }
  if (!detail.data) {
    return (
      <LoadFailure
        noun="change"
        error={detail.error}
        back={{ href: "/changes", label: "Back to changes" }}
        onRetry={() => void detail.refetch()}
        retrying={detail.isFetching}
      />
    );
  }

  const { proposal, resourceName, currentVersion, stale, diff, canDecide, canWithdraw } = detail.data;
  const pending = proposal.status === "pending";
  // Why there is no Approve: the author may not review their own change here.
  const ownWaits =
    pending && !canDecide && mayDecide.allowed && Boolean(me.data) && proposal.authorUserId === me.data?.user.id && review.data?.requireDifferentReviewer !== false;
  const kind = proposal.resourceType === "agent" ? "agent" : "skill";
  const title =
    proposal.kind === "restore"
      ? `Restore ${resourceName} to version ${proposal.restoreFrom}`
      : `Change to ${resourceName}`;

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: "/changes", label: "Changes" }}
        title={<VisibleText>{title}</VisibleText>}
        description={proposal.reason ? <VisibleText>{proposal.reason}</VisibleText> : undefined}
        meta={
          <>
            <Badge variant={STATUS_VARIANT[proposal.status] ?? "secondary"}>
              {STATUS_LABEL[proposal.status] ?? proposal.status}
            </Badge>
            <span className="text-[13px] text-muted-foreground">
              Proposed {relativeTime(proposal.createdAt)} by {proposal.authorEmail ?? "unknown"}
              {proposal.authorType === "api_token" ? " with an API token" : ""}
            </span>
          </>
        }
        actions={
          <Button asChild variant="outline">
            <Link href={resourceHref(proposal)}>Open {kind}</Link>
          </Button>
        }
      />

      {pending && stale ? (
        <Callout tone="warning" title={`The ${kind} changed since this was proposed`}>
          It was written against version {proposal.baseVersion}; the {kind} is now at version {currentVersion}.
          Approving it would overwrite that newer change, so approval is refused. Reject it, or ask the author to
          propose it again from the current version.
        </Callout>
      ) : null}
      {proposal.status === "approved" && proposal.resultVersion ? (
        <Callout tone="info" title={`Applied as version ${proposal.resultVersion}`}>
          Approved by {proposal.decidedByEmail ?? "a reviewer"} {proposal.decidedAt ? relativeTime(proposal.decidedAt) : ""}.
          {proposal.decisionNote ? ` “${proposal.decisionNote}”` : ""}
        </Callout>
      ) : null}
      {proposal.status === "rejected" || proposal.status === "withdrawn" ? (
        <Callout tone="neutral" title={STATUS_LABEL[proposal.status]}>
          By {proposal.decidedByEmail ?? "unknown"} {proposal.decidedAt ? relativeTime(proposal.decidedAt) : ""}.
          {proposal.decisionNote ? ` “${proposal.decisionNote}”` : ""}
        </Callout>
      ) : null}
      {proposal.status === "superseded" ? (
        <Callout tone="neutral" title="Superseded">
          Another change to this {kind} was approved first, so this one can no longer apply.
        </Callout>
      ) : null}

      <div className="grid gap-6 xl:grid-cols-[minmax(0,1fr)_20rem] xl:items-start [&>*]:min-w-0">
        <Card>
          <CardHeader>
            <CardTitle as="h2">What changes</CardTitle>
          </CardHeader>
          <CardContent>
            <DiffView diff={diff} />
          </CardContent>
        </Card>

        <div className="space-y-6">
          {pending && (canDecide || canWithdraw) ? (
            <Card>
              <CardHeader>
                <CardTitle as="h2">Decision</CardTitle>
              </CardHeader>
              <CardContent className="space-y-4">
                {ownWaits ? (
                  <p className="text-[13px] text-muted-foreground">
                    You proposed this change, and this organization asks for a different reviewer. Someone else who can
                    decide approvals has to approve it. You can withdraw it.
                  </p>
                ) : null}
                <Field label="Note" optional hint="Shown with the decision.">
                  <Textarea
                    value={note}
                    rows={3}
                    maxLength={2000}
                    onChange={(event) => setNote(event.target.value)}
                  />
                </Field>
                <div className="flex flex-col gap-2 sm:flex-row xl:flex-col">
                  {canDecide ? (
                    <>
                      <Button disabled={decide.isPending || stale} onClick={() => decide.mutate("approve")}>
                        <Check /> Approve
                      </Button>
                      <Button
                        variant="outline"
                        disabled={decide.isPending}
                        onClick={() => decide.mutate("reject")}
                      >
                        <X /> Reject
                      </Button>
                    </>
                  ) : null}
                  {canWithdraw ? (
                    <Button
                      variant="outline"
                      disabled={decide.isPending}
                      onClick={() => decide.mutate("withdraw")}
                    >
                      <Undo2 /> Withdraw
                    </Button>
                  ) : null}
                </div>
              </CardContent>
            </Card>
          ) : pending ? (
            <Callout tone="neutral" title="Waiting for a reviewer">
              Someone with permission to decide approvals
              {review.data?.requireDifferentReviewer === false ? "" : ", other than the author,"} approves or rejects it.
            </Callout>
          ) : null}

          <Card>
            <CardHeader>
              <CardTitle as="h2">Details</CardTitle>
            </CardHeader>
            <CardContent>
              <DescriptionList
                items={[
                  { label: kind === "agent" ? "Agent" : "Skill", value: <VisibleText>{resourceName}</VisibleText> },
                  { label: "Proposed against", value: `Version ${proposal.baseVersion}` },
                  { label: "Current version", value: `Version ${currentVersion}` },
                  { label: "Author", value: proposal.authorEmail ?? "unknown" },
                  {
                    label: "Made with",
                    value: proposal.authorType === "api_token" ? "API token" : "Signed-in user",
                  },
                  ...(proposal.client ? [{ label: "Client", value: <VisibleText>{proposal.client}</VisibleText>, mono: true }] : []),
                  { label: "Proposed", value: formatDateTime(proposal.createdAt) },
                ]}
              />
            </CardContent>
          </Card>
        </div>
      </div>
    </div>
  );
}
