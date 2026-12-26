"use client";

import Link from "next/link";
import { useQuery } from "@tanstack/react-query";

import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { VisibleText } from "@/components/ui/visible-text";
import { request } from "@/lib/http";
import type { components } from "@orbit/api-client";

type Proposal = components["schemas"]["SelfLearningProposal"];

/** Optimization proposals generated from this execution (#820). */
export function ExecutionProposals({ executionId }: { executionId: string }) {
  const query = useQuery({
    queryKey: ["self-learning", "execution", executionId],
    queryFn: () => request<Proposal[]>(`/api/v1/self-learning/proposals?executionId=${executionId}&limit=20`),
  });
  const rows = query.data ?? [];
  if (!rows.length) return null;
  return (
    <Card>
      <CardHeader><CardTitle as="h2">Improvement proposals</CardTitle></CardHeader>
      <CardContent>
        <ul className="divide-y">
          {rows.map((p) => (
            <li key={p.id} className="space-y-1 py-2 first:pt-0 last:pb-0">
              <div className="flex flex-wrap items-center gap-2">
                <Badge variant={p.status === "applied" ? "success" : p.status === "rejected" ? "destructive" : "secondary"}>{p.status}</Badge>
                <Link className="text-sm font-medium underline-offset-4 hover:underline" href={p.resourceType === "agent" ? `/agents/${p.resourceId}` : `/skills/${p.resourceId}`}>
                  Open {p.resourceType}
                </Link>
                <span className="text-xs text-muted-foreground">{p.estimatedToolCallsSaved} avoidable {p.estimatedToolCallsSaved === 1 ? "call" : "calls"} counted in this run</span>
              </div>
              <p className="text-[13px] text-muted-foreground"><VisibleText>{p.rationale}</VisibleText></p>
            </li>
          ))}
        </ul>
      </CardContent>
    </Card>
  );
}
