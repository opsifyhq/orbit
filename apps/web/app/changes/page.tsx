"use client";

import Link from "next/link";
import { Suspense } from "react";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { GitPullRequestArrow } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { EmptyState } from "@/components/ui/empty-state";
import { PageHeader } from "@/components/ui/page-header";
import { ListCard, ListCount, ListRow, ListSkeleton, ROW_LINK } from "@/components/ui/resource-list";
import { Segmented } from "@/components/ui/segmented";
import { Skeleton } from "@/components/ui/skeleton";
import { VisibleText } from "@/components/ui/visible-text";
import { REVIEW_MODE_LABEL, STATUS_LABEL, STATUS_VARIANT, useChangeProposalPages, useChangeReview } from "@/lib/changes";
import { useMe } from "@/lib/queries";
import type { ChangeProposal } from "@/lib/types";
import { relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

const FILTERS = ["pending", "approved", "rejected", "all"] as const;
type Filter = (typeof FILTERS)[number];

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
  // In the address, so Back from a change returns to the same list and a view can be linked.
  const filter = FILTERS.find((value) => value === params.get("status")) ?? "pending";
  const router = useRouter();
  const pathname = usePathname();
  function setFilter(value: Filter) {
    const next = new URLSearchParams(params.toString());
    if (value === "pending") next.delete("status");
    else next.set("status", value);
    const query = next.toString();
    router.replace(query ? `${pathname}?${query}` : pathname, { scroll: false });
  }
  const review = useChangeReview();
  const proposals = useChangeProposalPages({
    status: filter === "all" ? undefined : filter,
    resourceId,
  });
  const items = proposals.data?.pages.flatMap((page) => page.items) ?? [];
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
          Showing changes to one {items[0]?.resourceType ?? "resource"}.{" "}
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
      <StaleNotice what="This list" query={proposals} />
      {proposals.isLoading ? (
        <ListSkeleton />
      ) : proposals.isLoadingError ? (
        <LoadError title="Changes could not be loaded" query={proposals} />
      ) : items.length ? (
        <>
          <ListCard columns={["Change", "Status", "Author", "Proposed"]} selectable={false}>
            {items.map((proposal) => (
              <ProposalRow key={proposal.id} proposal={proposal} mine={Boolean(myId) && proposal.authorUserId === myId} />
            ))}
          </ListCard>
          <ListCount
            shown={items.length}
            total={proposals.data?.pages.at(-1)?.total ?? items.length}
            singular="change"
            plural="changes"
            verb="shown"
          />
          {proposals.hasNextPage ? (
            <div className="flex justify-center">
              <Button
                variant="outline"
                className="w-full sm:w-auto"
                loading={proposals.isFetchingNextPage}
                onClick={() => void proposals.fetchNextPage()}
              >
                Load older changes
              </Button>
            </div>
          ) : null}
          {proposals.isFetchNextPageError ? (
            <Callout tone="danger" title="Older changes could not be loaded">
              {errorMessage(proposals.error)}
            </Callout>
          ) : null}
        </>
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
            <VisibleText>{proposal.resourceName ?? "Deleted resource"}</VisibleText>
          </Link>
          <p className="mt-0.5 truncate text-[13px] text-muted-foreground">
            {proposal.resourceType === "agent" ? "Agent" : "Skill"} · {what} from version {proposal.baseVersion}
            <VisibleText>{proposal.reason ? ` · ${proposal.reason}` : ""}</VisibleText>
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
