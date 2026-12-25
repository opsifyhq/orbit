"use client";

import Link from "next/link";
import { GitPullRequestArrow } from "lucide-react";

import { Callout } from "@/components/ui/callout";
import { VisibleText } from "@/components/ui/visible-text";
import { useChangeProposals, type ChangeResource } from "@/lib/changes";

const SHOWN = 3;

/**
 * The changes waiting on this agent or skill, each a link. The Review entry is only in the menu
 * of people who decide, so this is how everyone else finds a proposal again.
 */
export function PendingChanges({ resource, id }: { resource: ChangeResource; id: string }) {
  const proposals = useChangeProposals({ status: "pending", resourceType: resource, resourceId: id });
  const waiting = proposals.data?.items ?? [];
  if (waiting.length === 0) return null;
  const more = waiting.length - SHOWN;
  return (
    <Callout tone="neutral" icon={<GitPullRequestArrow />} title={waiting.length === 1 ? "A change waits for review" : `${waiting.length} changes wait for review`}>
      <ul className="space-y-1">
        {waiting.slice(0, SHOWN).map((change) => (
          <li key={change.id}>
            <Link href={`/changes/${change.id}`} className="break-words font-medium text-foreground underline underline-offset-2">
              <VisibleText>{change.reason?.trim() || "Open the proposed change"}</VisibleText>
            </Link>
          </li>
        ))}
        {more > 0 ? (
          <li>
            <Link href="/changes" className="text-foreground underline underline-offset-2">
              {more} more in Changes
            </Link>
          </li>
        ) : null}
      </ul>
    </Callout>
  );
}
