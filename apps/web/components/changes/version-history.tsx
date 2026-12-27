"use client";

import Link from "next/link";
import { useState } from "react";
import { useRouter } from "next/navigation";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { GitCompareArrows, RotateCcw } from "lucide-react";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
import { DiffView } from "@/components/changes/diff-view";
import { ProposeDialog } from "@/components/changes/propose-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import {
  changeKeys,
  compareVersions,
  isReviewRequired,
  proposeAgentChange,
  proposeSkillChange,
  restoreVersion,
  useChangeProposals,
  useChangeReview,
  type ChangeResource,
} from "@/lib/changes";
import { queryKeys } from "@/lib/queries";
import { formatDateTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

export interface VersionRow {
  id: string;
  version: number;
  checksum: string;
  createdAt: string;
}

/**
 * Version history of an agent or skill: compare any two versions, restore an earlier
 * one (appended as a new version), or propose the restore when changes are reviewed.
 */
export function VersionHistory({
  resource,
  resourceId,
  currentVersion,
  versions,
  loading,
  canRestore = true,
  canPropose = false,
}: {
  resource: ChangeResource;
  resourceId: string;
  currentVersion: number;
  versions: VersionRow[];
  loading?: boolean;
  canRestore?: boolean;
  /** The viewer cannot change this item, but may propose to. */
  canPropose?: boolean;
}) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  // Restoring writes a new version, so it needs a role that can change agents and skills.
  const canWrite = useCan("agents:write").allowed;
  const review = useChangeReview();
  const proposes = !canRestore || review.data?.reviewRequiredForMe === true;
  const pending = useChangeProposals({ status: "pending", resourceType: resource, resourceId });
  const sorted = [...versions].sort((a, b) => b.version - a.version);
  const oldest = sorted.at(-1)?.version;
  const [from, setFrom] = useState<number | null>(null);
  const [to, setTo] = useState<number | null>(null);
  const [proposing, setProposing] = useState<number | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const left = from ?? (currentVersion > 1 ? currentVersion - 1 : null);
  const right = to ?? currentVersion;

  const diff = useQuery({
    queryKey: changeKeys.compare(resource, resourceId, left ?? 0, right),
    queryFn: () => compareVersions(resource, resourceId, left!, right),
    enabled: left !== null && left !== right && sorted.some((row) => row.version === left),
  });

  async function refresh() {
    await Promise.all(
      resource === "agent"
        ? [
            queryClient.invalidateQueries({ queryKey: queryKeys.agent(resourceId) }),
            queryClient.invalidateQueries({ queryKey: queryKeys.agentVersions(resourceId) }),
            queryClient.invalidateQueries({ queryKey: queryKeys.agents() }),
          ]
        : [
            queryClient.invalidateQueries({ queryKey: queryKeys.skill(resourceId) }),
            queryClient.invalidateQueries({ queryKey: changeKeys.skillVersions(resourceId) }),
            queryClient.invalidateQueries({ queryKey: queryKeys.skills }),
          ],
    );
    await queryClient.invalidateQueries({ queryKey: changeKeys.lists });
  }

  async function restore(version: number) {
    if (proposes) {
      setProposing(version);
      return;
    }
    const ok = await confirm({
      title: `Restore version ${version}?`,
      description: `Version ${version}'s configuration becomes version ${currentVersion + 1}. Every version stays in the history, so you can undo this the same way.`,
      confirmLabel: "Restore",
    });
    if (!ok) return;
    try {
      await restoreVersion(resource, resourceId, version, currentVersion);
      toast.success(`Version ${version} restored as version ${currentVersion + 1}`);
      setFrom(null);
      setTo(null);
      await refresh();
    } catch (error) {
      if (isReviewRequired(error)) {
        await queryClient.invalidateQueries({ queryKey: changeKeys.review });
        setProposing(version);
      } else {
        toast.error(errorMessage(error));
      }
    }
  }

  async function propose(reason: string) {
    if (proposing === null) return;
    setSubmitting(true);
    try {
      const input = { restoreFrom: proposing, baseVersion: currentVersion, reason };
      const proposal =
        resource === "agent"
          ? await proposeAgentChange(resourceId, input)
          : await proposeSkillChange(resourceId, input);
      toast.success("Restore submitted for review");
      setProposing(null);
      await queryClient.invalidateQueries({ queryKey: changeKeys.lists });
      await queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
      router.push(`/changes/${proposal.id}`);
    } catch (error) {
      toast.error(errorMessage(error));
    } finally {
      setSubmitting(false);
    }
  }

  const pendingCount = pending.data?.total ?? 0;

  return (
    <div className="space-y-4">
      {pendingCount > 0 ? (
        <Callout
          tone="warning"
          title={pendingCount === 1 ? "1 change waits for review" : `${pendingCount} changes wait for review`}
          action={
            <Button asChild size="sm" variant="outline">
              <Link
                href={
                  pendingCount === 1 && pending.data?.items[0]
                    ? `/changes/${pending.data.items[0].id}`
                    : `/changes?resourceId=${resourceId}`
                }
              >
                Review
              </Link>
            </Button>
          }
        />
      ) : null}

      <Card className="overflow-hidden">
        {loading ? (
          <div className="p-5">
            <Skeleton className="h-9" />
          </div>
        ) : (
          <ul>
            {sorted.map((row) => {
              const current = row.version === currentVersion;
              return (
                <li
                  key={row.id}
                  className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 border-b px-4 py-3 last:border-b-0 sm:px-5"
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <span className="text-sm font-medium">Version {row.version}</span>
                    {current ? <Badge>Current</Badge> : null}
                    <span className="tabular hidden text-[13px] text-muted-foreground sm:inline">
                      {formatDateTime(row.createdAt)}
                    </span>
                  </div>
                  <div className="flex items-center gap-2">
                    <span className="hidden font-mono text-xs text-muted-foreground md:inline" title={`Checksum ${row.checksum}`}>
                      {row.checksum.slice(0, 12)}
                    </span>
                    {current ? null : (
                      <>
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() => {
                            setFrom(row.version);
                            setTo(currentVersion);
                          }}
                        >
                          <GitCompareArrows /> Compare
                        </Button>
                        {(canRestore || canPropose) && canWrite ? (
                          <Button size="sm" variant="outline" onClick={() => void restore(row.version)}>
                            <RotateCcw />
                            {proposes ? "Propose restore" : "Restore"}
                          </Button>
                        ) : null}
                      </>
                    )}
                  </div>
                  <span className="tabular w-full text-[13px] text-muted-foreground sm:hidden">
                    {formatDateTime(row.createdAt)}
                  </span>
                </li>
              );
            })}
          </ul>
        )}
      </Card>

      {sorted.length > 1 ? (
        <Card>
          <CardHeader className="flex-row flex-wrap items-end justify-between gap-3 space-y-0">
            <CardTitle as="h2">Compare versions</CardTitle>
            <div className="flex items-center gap-2">
              <Select
                aria-label="Compare from version"
                className="w-auto"
                value={left ?? ""}
                onChange={(event) => setFrom(Number(event.target.value))}
              >
                {sorted.map((row) => (
                  <option key={row.version} value={row.version}>
                    Version {row.version}
                  </option>
                ))}
              </Select>
              <span className="text-muted-foreground">→</span>
              <Select
                aria-label="Compare to version"
                className="w-auto"
                value={right}
                onChange={(event) => setTo(Number(event.target.value))}
              >
                {sorted.map((row) => (
                  <option key={row.version} value={row.version}>
                    Version {row.version}
                  </option>
                ))}
              </Select>
            </div>
          </CardHeader>
          <CardContent>
            {left === right ? (
              <p className="text-[13px] text-muted-foreground">Pick two different versions.</p>
            ) : diff.isLoading ? (
              <Skeleton className="h-40" />
            ) : diff.data ? (
              <DiffView diff={diff.data} />
            ) : diff.error ? (
              <p className="text-[13px] text-destructive">{errorMessage(diff.error)}</p>
            ) : null}
          </CardContent>
        </Card>
      ) : null}

      <p className="text-[13px] text-muted-foreground">
        Every save creates a new immutable version
        {resource === "agent" ? "; past executions keep the version they ran with" : ""}. Restoring
        appends the earlier configuration as a new version, so nothing is lost.
        {oldest && oldest > 1 ? ` History starts at version ${oldest}; earlier content was not kept.` : ""}
      </p>

      <ProposeDialog
        open={proposing !== null}
        onOpenChange={(open) => (open ? null : setProposing(null))}
        title={proposing !== null ? `Propose restoring version ${proposing}` : undefined}
        submitting={submitting}
        onSubmit={(reason) => void propose(reason)}
      />
    </div>
  );
}
