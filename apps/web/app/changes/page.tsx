"use client";

import Link from "next/link";
import { Suspense, useState } from "react";
import { useSearchParams } from "next/navigation";
import { GitPullRequestArrow } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Callout } from "@/components/ui/callout";
import { LoadError } from "@/components/ui/load-error";
import { EmptyState } from "@/components/ui/empty-state";
import { PageHeader } from "@/components/ui/page-header";
import { ListCard, ListRow, ListSkeleton, ROW_LINK } from "@/components/ui/resource-list";
import { Segmented } from "@/components/ui/segmented";
import { Skeleton } from "@/components/ui/skeleton";
import { REVIEW_MODE_LABEL, STATUS_LABEL, STATUS_VARIANT, useChangeProposals, useChangeReview } from "@/lib/changes";
import { useMe } from "@/lib/queries";
import type { ChangeProposal } from "@/lib/types";
import { relativeTime } from "@/lib/utils";

type Filter = "pending" | "approved" | "rejected" | "all";


export default function ChangesPage() {
  return (
    <Suspense fallback={<Skeleton className="h-96 rounded-xl" />}>
      <ChangesList />
    </Suspense>
  );
}

function ChangesList() {
  const params = useSearchParams();
  const resourceId = params.get("resourceId") ?? undefined;
  const [filter, setFilter] = useState<Filter>("pending");
  const review = useChangeReview();
  const proposals = useChangeProposals({
    status: filter === "all" ? undefined : filter,
    resourceId,
  });
  const mode = review.data?.mode ?? "off";
  const myId = useMe().data?.user.id;

  return (
    <div className="space-y-6">
      <PageHeader
        title="Changes"
        description={
          mode === "off"
            ? "Proposed changes to agents and skills. A proposed change takes effect when a reviewer approves it, and only if nobody changed the agent or skill since it was proposed."
            : "Proposed changes to agents and skills. A change takes effect only when a reviewer approves it, and only if nobody changed the agent or skill since it was proposed."
        }
      />
      {review.data ? (
        <Callout tone="neutral" title={`Review: ${REVIEW_MODE_LABEL[mode] ?? mode}`}>
          {mode === "off"
            ? (
              <>
                Changes save directly. Anyone who can edit agents or skills may still propose a change for review.
                Owners turn review on in{" "}
                <Link href="/settings" className="font-medium text-foreground underline underline-offset-2">
                  Settings
                </Link>
                , under Change review.
              </>
            )
            : mode === "api_tokens"
              ? "Changes made with an API token (automation, MCP clients, scripts) wait here for a person to approve them."
              : "Every change to an agent's configuration or a skill waits here for approval."}
        </Callout>
      ) : null}
      {resourceId ? (
        <p className="text-[13px] text-muted-foreground">
          Showing changes to one {proposals.data?.items[0]?.resourceType ?? "resource"}.{" "}
          <Link href="/changes" className="font-medium text-foreground underline underline-offset-2">
            Show all
          </Link>
        </p>
      ) : null}
      <Segmented
        label="Status"
        value={filter}
        onChange={setFilter}
        options={[
          { value: "pending", label: "Pending" },
          { value: "approved", label: "Approved" },
          { value: "rejected", label: "Rejected" },
          { value: "all", label: "All" },
        ]}
      />
      {proposals.isLoading ? (
        <ListSkeleton />
      ) : proposals.error ? (
        <LoadError title="Changes could not be loaded" query={proposals} />
      ) : proposals.data?.items.length ? (
        <ListCard columns={["Change", "Status", "Author", "Proposed"]} selectable={false}>
          {proposals.data.items.map((proposal) => (
            <ProposalRow key={proposal.id} proposal={proposal} mine={Boolean(myId) && proposal.authorUserId === myId} />
          ))}
        </ListCard>
      ) : (
        <EmptyState
          icon={<GitPullRequestArrow />}
          title={filter === "pending" ? "Nothing waits for review" : "No changes here"}
          description={
            filter === "pending"
              ? "Proposed changes to agents and skills appear here until someone approves or rejects them."
              : undefined
          }
        />
      )}
    </div>
  );
}

function ProposalRow({ proposal, mine }: { proposal: ChangeProposal; mine: boolean }) {
  const what = proposal.kind === "restore" ? `Restore version ${proposal.restoreFrom}` : "Edit";
  return (
    <ListRow
      name={
        <>
          <Link href={`/changes/${proposal.id}`} className={ROW_LINK}>
            {proposal.resourceName ?? "Deleted resource"}
          </Link>
          <p className="mt-0.5 truncate text-[13px] text-muted-foreground">
            {proposal.resourceType === "agent" ? "Agent" : "Skill"} · {what} from version {proposal.baseVersion}
            {proposal.reason ? ` · ${proposal.reason}` : ""}
          </p>
        </>
      }
      status={<Badge variant={STATUS_VARIANT[proposal.status] ?? "secondary"}>{STATUS_LABEL[proposal.status] ?? proposal.status}</Badge>}
      details={
        <span className="truncate text-muted-foreground">
          {proposal.authorEmail ?? "Unknown"}
          {mine ? " (you)" : ""}
          {proposal.authorType === "api_token" ? " (API token)" : ""}
        </span>
      }
      updated={relativeTime(proposal.createdAt)}
    />
  );
}
