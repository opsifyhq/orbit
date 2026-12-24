import { Ban, Server } from "lucide-react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { EmptyState } from "@/components/ui/empty-state";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { Status, type StatusMeta } from "@/components/ui/status";
import { api } from "@/lib/api";
import { useMeta, useMe, useWorkers, queryKeys, unwrap } from "@/lib/queries";
import { brandName } from "@/lib/presentation";
import { brokerOnlyHosts, codeHostName, credentialFindings, findingLabel, keepsInstances } from "@/lib/readiness";
import { relativeTime } from "@/lib/utils";
import { workerVersionState } from "@/lib/worker-versions";
import { workerState, type WorkerState } from "@/lib/worker-state";
import { toolSummary } from "@/lib/worker-tools";
import { errorMessage } from "@orbit/api-client";

import { targetLabel } from "./shared";
import { hasPermission } from "@/lib/access";

const STATE: Record<WorkerState, StatusMeta> = {
  live: { label: "Live", tone: "success", shape: "solid" },
  stale: { label: "Stale", tone: "warning", shape: "alert" },
  offline: { label: "Offline", tone: "neutral", shape: "slash" },
};

/** Workers that have reported a heartbeat. */
export function LiveWorkersSection({
  workers,
  profileNames,
}: {
  workers: ReturnType<typeof useWorkers>;
  /** Profile names by id, so a worker says which profile it runs. */
  profileNames: Map<string, string>;
}) {
  const workerList = workers.data ?? [];
  const meta = useMeta();
  const me = useMe();
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const canRevoke = hasPermission(me.data?.permissions, "settings:write");
  const platformVersion = meta.data?.version;
  const revoke = useMutation({
    mutationFn: async (tokenId: string) =>
      unwrap(
        await api.DELETE("/api/v1/worker-tokens/{token_id}", {
          params: { path: { token_id: tokenId } },
        }),
      ),
    onSuccess: () => {
      toast.success("Worker token revoked");
      void queryClient.invalidateQueries({ queryKey: queryKeys.workers });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  async function revokeWorker(workerId: string, tokenId: string) {
    const approved = await confirm({
      title: "Revoke this worker token?",
      description: (
        <>
          <span className="font-mono">{workerId}</span> loses access after its next request.
          A running execution can still finish, but the worker cannot claim new work.
        </>
      ),
      confirmLabel: "Revoke token",
      destructive: true,
    });
    if (approved) revoke.mutate(tokenId);
  }
  return (
    <Section
      title="Live workers"
      count={workers.data ? workerList.length : undefined}
      description="Workers that have reported a heartbeat. A worker is stale when its heartbeat stops, and offline when its token no longer works, as after Stop."
    >
      {workers.isLoading ? (
        <Card className="overflow-hidden">
          <div className="px-5 py-4">
            <Skeleton className="h-10" />
          </div>
        </Card>
      ) : workers.isError ? (
        <Callout
          tone="danger"
          title="Workers could not be loaded"
          action={
            <Button size="sm" variant="outline" onClick={() => void workers.refetch()}>
              Try again
            </Button>
          }
        >
          {errorMessage(workers.error)}
        </Callout>
      ) : !workerList.length ? (
        <EmptyState
          icon={<Server />}
          title="No workers are connected"
          description="Add a worker above, or start one from a worker setup. A worker appears here after its first heartbeat."
        />
      ) : (
        <div className="space-y-3">
        {/* A safety fact about a worker is its own notice, never a line inside its row. */}
        {workerList.map((worker) => {
          const found = credentialFindings(worker.isolation ?? []);
          if (!found.length) return null;
          const hosts = [...new Set(found.flatMap((finding) => finding.codeHosts))].map(codeHostName);
          return (
            <Callout
              key={worker.workerId}
              tone="warning"
              title={
                <>
                  An agent can read login material on worker{" "}
                  <span className="break-all font-mono text-[13px]">{worker.workerId}</span>
                </>
              }
            >
              <p className="break-words">
                Found {found.map(findingLabel).join(", ")} where an agent can read it.
                {hosts.length
                  ? ` This worker takes no work under a completion policy for ${hosts.join(" and ")}.`
                  : ""}{" "}
                Run the worker in a home directory without it.
              </p>
            </Callout>
          );
        })}
        <Card className="overflow-hidden">
          <div
            aria-hidden
            className="hidden grid-cols-[minmax(0,1fr)_7rem_12rem_9rem] gap-x-4 border-b bg-subtle px-5 py-2 text-xs font-medium text-muted-foreground md:grid"
          >
            <span>Worker</span>
            <span>State</span>
            <span>Harnesses</span>
            <span className="text-right">Last heartbeat</span>
          </div>
          <ul>
            {workerList.map((worker) => (
              <li
                key={worker.workerId}
                className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 gap-y-1.5 border-b px-4 py-3.5 last:border-b-0 sm:px-5 md:grid-cols-[minmax(0,1fr)_7rem_12rem_9rem]"
              >
                <div className="min-w-0">
                  <p className="truncate font-mono text-[13px]" title={worker.workerId}>
                    {worker.workerId}
                  </p>
                  <p className="mt-0.5 break-words text-[13px] text-muted-foreground md:truncate">
                    {worker.profileId && profileNames.get(worker.profileId)
                      ? `${profileNames.get(worker.profileId)} · `
                      : ""}
                    {targetLabel(worker.target)} target
                    {worker.hostname ? ` on ${worker.hostname}` : ""}
                    {worker.version ? ` · v${worker.version}` : " · version unknown"}
                    {worker.tokenName ? ` · token ${worker.tokenName}` : ""}
                  </p>
                  <div className="mt-1 flex flex-wrap gap-1.5">
                    {(() => {
                      const state = workerVersionState(worker.version ?? undefined, platformVersion);
                      if (state === "legacy") return <Badge variant="warning">Legacy worker</Badge>;
                      if (state === "outdated") return <Badge variant="warning">Outdated</Badge>;
                      if (state === "newer") return <Badge variant="outline">Newer than platform</Badge>;
                      return <Badge variant="success">Current version</Badge>;
                    })()}
                    {!worker.tokenId || !worker.tokenName ? (
                      <Badge variant="warning">Unmanaged</Badge>
                    ) : null}
                    {worker.tokenId && !worker.profileId ? (
                      <Badge variant="outline">Org-wide token</Badge>
                    ) : null}
                    {credentialFindings(worker.isolation ?? []).length ? (
                      <Badge variant="warning">Login material in reach</Badge>
                    ) : null}
                    {worker.tokenRevokedAt ? <Badge variant="destructive">Token revoked</Badge> : null}
                    {worker.tokenExpiresAt && !worker.tokenRevokedAt ? (
                      <Badge variant="outline">Token {workerState(worker) === "offline" ? "expired" : "expires"} {relativeTime(worker.tokenExpiresAt)}</Badge>
                    ) : null}
                  </div>
                  {worker.connectors.length ? (
                    <p className="mt-1 break-words text-xs text-muted-foreground md:truncate" title={worker.connectors.map(brandName).join(", ")}>
                      Connectors: {worker.connectors.map(brandName).join(", ")}
                    </p>
                  ) : null}
                  {worker.tools.length ? (
                    <p className="mt-0.5 truncate text-xs text-muted-foreground" title={toolSummary(worker.tools)}>
                      Tools: {toolSummary(worker.tools)}
                    </p>
                  ) : null}
                  {brokerOnlyHosts(worker).length ? (
                    <p className="mt-0.5 break-words text-xs text-muted-foreground">
                      Takes policy work for {brokerOnlyHosts(worker).map(codeHostName).join(" and ")}: no credential
                      for it in the agent&apos;s reach
                    </p>
                  ) : null}
                  {keepsInstances(worker.isolation ?? []) ? (
                    <p className="mt-0.5 break-words text-xs text-warning">
                      Keeps long-running harness instances. This worker takes no work under a completion policy.
                    </p>
                  ) : null}
                </div>
                <Status
                  className="justify-self-end md:justify-self-start"
                  meta={STATE[workerState(worker)]}
                />
                <div className="col-span-2 flex flex-wrap gap-1.5 md:col-span-1">
                  <span className="sr-only">Harnesses: </span>
                  {worker.harnesses.map((item) => (
                    <Badge key={item} variant="secondary">
                      {brandName(item)}
                    </Badge>
                  ))}
                </div>
                <div className="col-span-2 flex items-center justify-end gap-2 md:col-span-1">
                  <p className="tabular text-xs text-muted-foreground md:text-[13px]">
                    <span className="md:sr-only">Last heartbeat </span>
                    {relativeTime(worker.lastHeartbeatAt)}
                  </p>
                  {canRevoke && worker.tokenId && worker.tokenName && !worker.tokenRevokedAt ? (
                    <Button
                      size="icon"
                      variant="ghost"
                      aria-label={`Revoke the token for ${worker.workerId}`}
                      title="Revoke this worker token"
                      loading={revoke.isPending && revoke.variables === worker.tokenId}
                      onClick={() => void revokeWorker(worker.workerId, worker.tokenId!)}
                    >
                      <Ban />
                    </Button>
                  ) : null}
                </div>
              </li>
            ))}
          </ul>
        </Card>
        </div>
      )}
    </Section>
  );
}
