"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { Skeleton } from "@/components/ui/skeleton";
import { VisibleText } from "@/components/ui/visible-text";
import { changeKeys } from "@/lib/changes";
import { request } from "@/lib/http";
import { queryKeys } from "@/lib/query-keys";
import { errorMessage, type components } from "@orbit/api-client";
import { relativeTime } from "@/lib/utils";

type Proposal = components["schemas"]["SelfLearningProposal"];

/** Self-learning improvement proposals for one agent or skill (#820). */
export function SelfLearningProposals({ resourceType, resourceId }: { resourceType: "agent" | "skill"; resourceId: string }) {
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  // Approving applies a change to the agent or skill, so it needs both.
  const canDecide = useCan("approvals:decide");
  const canWrite = useCan("agents:write");
  const mayDecide = canDecide.allowed && canWrite.allowed;
  const key = ["self-learning", resourceType, resourceId] as const;
  const query = useQuery({
    queryKey: key,
    queryFn: () => request<Proposal[]>(`/api/v1/self-learning/proposals?resourceType=${resourceType}&resourceId=${resourceId}&limit=20`),
  });
  const decide = useMutation({
    mutationFn: ({ id, action }: { id: string; action: "approve" | "reject" }) =>
      request<Proposal>(`/api/v1/self-learning/proposals/${id}/${action}`, { method: "POST", body: JSON.stringify({}) }),
    onSuccess: (_, { action }) => {
      // Approving applies a new version through change review: the resource, its versions
      // and lists, the linked change proposal and the dashboard's counts all change.
      const keys: (readonly unknown[])[] = [
        ["self-learning"],
        changeKeys.lists,
        changeKeys.details,
        queryKeys.dashboard,
      ];
      if (resourceType === "agent") keys.push(queryKeys.agent(resourceId), ["agents"]);
      else keys.push(queryKeys.skills);
      for (const queryKey of keys) void queryClient.invalidateQueries({ queryKey });
      toast.success(action === "approve" ? "Proposal approved" : "Proposal rejected");
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  const deciding = (id: string, action: "approve" | "reject") =>
    decide.isPending && decide.variables?.id === id && decide.variables.action === action;
  if (!query.data) {
    return (
      <Card>
        <CardHeader><CardTitle as="h2">Improvements</CardTitle></CardHeader>
        <CardContent>
          {query.isError ? (
            <Callout tone="danger" title="Could not load improvement proposals">
              <p>{errorMessage(query.error)}</p>
              <Button type="button" variant="outline" size="sm" className="mt-3" onClick={() => void query.refetch()}>
                Try again
              </Button>
            </Callout>
          ) : (
            <Skeleton className="h-16" />
          )}
        </CardContent>
      </Card>
    );
  }
  const rows = query.data;
  return (
    <Card>
      <CardHeader><CardTitle as="h2">Improvements</CardTitle></CardHeader>
      <CardContent>
        {rows.length === 0 ? (
          <p className="text-[13px] text-muted-foreground">No self-learning proposals yet. When enabled, completed runs with repeated, failed or refused tool calls can propose instruction updates for review.</p>
        ) : (
          <ul className="divide-y">
            {rows.map((p) => (
              <li key={p.id} className="space-y-2 py-3 first:pt-0 last:pb-0">
                <div className="flex flex-wrap items-center gap-2">
                  <Badge variant={p.status === "applied" ? "success" : p.status === "rejected" ? "destructive" : "secondary"}>{p.status}</Badge>
                  <span className="text-xs text-muted-foreground">base v{p.baseVersion} · {p.confidence} confidence · {p.risk} risk · {p.estimatedToolCallsSaved} avoidable {p.estimatedToolCallsSaved === 1 ? "call" : "calls"} counted · {relativeTime(p.createdAt)}</span>
                </div>
                <p className="text-[13px]"><VisibleText>{p.rationale}</VisibleText></p>
                <details className="text-[13px]">
                  <summary className="cursor-pointer font-medium">Evidence and proposed text</summary>
                  <pre className="mt-2 max-h-40 overflow-auto rounded border bg-muted/40 p-2 text-xs"><VisibleText>{JSON.stringify(p.evidence) ?? ""}</VisibleText></pre>
                  <div className="mt-2 grid gap-2 md:grid-cols-2">
                    <div><p className="text-xs font-medium text-muted-foreground">Before</p><pre className="mt-1 max-h-64 overflow-auto whitespace-pre-wrap rounded border bg-muted/40 p-2 text-xs"><VisibleText>{p.beforeText}</VisibleText></pre></div>
                    <div><p className="text-xs font-medium text-muted-foreground">After</p><pre className="mt-1 max-h-64 overflow-auto whitespace-pre-wrap rounded border bg-muted/40 p-2 text-xs"><VisibleText>{p.afterText}</VisibleText></pre></div>
                  </div>
                </details>
                {p.status !== "proposed" ? null : !mayDecide ? (
                  canDecide.loading ? null : (
                    <p className="text-[13px] text-muted-foreground">
                      {canDecide.allowed
                        ? canWrite.reason("apply proposals")
                        : canDecide.reason("approve or reject proposals")}
                    </p>
                  )
                ) : (
                  <div className="flex flex-wrap gap-2">
                    <Button type="button" size="sm" loading={deciding(p.id, "approve")} disabled={deciding(p.id, "reject")} onClick={() => decide.mutate({ id: p.id, action: "approve" })}>Approve &amp; apply</Button>
                    <Button type="button" size="sm" variant="outline" loading={deciding(p.id, "reject")} disabled={deciding(p.id, "approve")} onClick={async () => { if (await confirm({ title: "Reject proposal?", description: "The definition stays unchanged.", confirmLabel: "Reject" })) decide.mutate({ id: p.id, action: "reject" }); }}>Reject</Button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}
