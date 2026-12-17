"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { request } from "@/lib/http";
import { errorMessage } from "@orbit/api-client";
import { relativeTime } from "@/lib/utils";

type Proposal = {
  id: string; resourceType: string; resourceId: string; sourceExecutionId: string | null;
  baseVersion: number; beforeText: string; afterText: string; evidence: Record<string, unknown>;
  rationale: string; confidence: string; risk: string; estimatedToolCallsSaved: number;
  estimatedTokensSaved: number; status: string; resultVersion: number | null; createdAt: string;
};

/** Self-learning improvement proposals for one agent or skill (#820). */
export function SelfLearningProposals({ resourceType, resourceId }: { resourceType: "agent" | "skill"; resourceId: string }) {
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const key = ["self-learning", resourceType, resourceId] as const;
  const query = useQuery({
    queryKey: key,
    queryFn: () => request<Proposal[]>(`/api/v1/self-learning/proposals?resourceType=${resourceType}&resourceId=${resourceId}&limit=20`),
  });
  const decide = useMutation({
    mutationFn: ({ id, action }: { id: string; action: "approve" | "reject" }) =>
      request<Proposal>(`/api/v1/self-learning/proposals/${id}/${action}`, { method: "POST", body: JSON.stringify({}) }),
    onSuccess: () => { void queryClient.invalidateQueries({ queryKey: key }); toast.success("Proposal updated"); },
    onError: (error) => toast.error(errorMessage(error)),
  });
  if (query.isLoading) return null;
  if (query.isError) return null;
  const rows = query.data ?? [];
  return (
    <Card>
      <CardHeader><CardTitle as="h2">Improvements</CardTitle></CardHeader>
      <CardContent>
        {rows.length === 0 ? (
          <p className="text-[13px] text-muted-foreground">No self-learning proposals yet. When enabled, completed runs with repeated or failed tool calls can propose instruction updates for review.</p>
        ) : (
          <ul className="divide-y">
            {rows.map((p) => (
              <li key={p.id} className="space-y-2 py-3 first:pt-0 last:pb-0">
                <div className="flex flex-wrap items-center gap-2">
                  <Badge variant={p.status === "applied" ? "success" : p.status === "rejected" ? "destructive" : "secondary"}>{p.status}</Badge>
                  <span className="text-xs text-muted-foreground">base v{p.baseVersion} · {p.confidence} confidence · {p.risk} risk · saves ~{p.estimatedToolCallsSaved} calls / ~{p.estimatedTokensSaved} tokens · {relativeTime(p.createdAt)}</span>
                </div>
                <p className="text-[13px]">{p.rationale}</p>
                <details className="text-[13px]">
                  <summary className="cursor-pointer font-medium">Evidence and proposed text</summary>
                  <pre className="mt-2 max-h-40 overflow-auto rounded border bg-muted/40 p-2 text-xs">{JSON.stringify(p.evidence)}</pre>
                  <div className="mt-2 grid gap-2 md:grid-cols-2">
                    <div><p className="text-xs font-medium text-muted-foreground">Before</p><pre className="mt-1 max-h-64 overflow-auto whitespace-pre-wrap rounded border bg-muted/40 p-2 text-xs">{p.beforeText}</pre></div>
                    <div><p className="text-xs font-medium text-muted-foreground">After</p><pre className="mt-1 max-h-64 overflow-auto whitespace-pre-wrap rounded border bg-muted/40 p-2 text-xs">{p.afterText}</pre></div>
                  </div>
                </details>
                {p.status === "proposed" ? (
                  <div className="flex flex-wrap gap-2">
                    <Button type="button" size="sm" loading={decide.isPending} onClick={() => decide.mutate({ id: p.id, action: "approve" })}>Approve &amp; apply</Button>
                    <Button type="button" size="sm" variant="outline" loading={decide.isPending} onClick={async () => { if (await confirm({ title: "Reject proposal?", description: "The definition stays unchanged.", confirmLabel: "Reject" })) decide.mutate({ id: p.id, action: "reject" }); }}>Reject</Button>
                  </div>
                ) : null}
              </li>
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}
