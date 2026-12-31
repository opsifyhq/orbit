"use client";

import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { useParams } from "next/navigation";
import { IncidentReviewGate } from "@/components/role-gate";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { LoadError } from "@/components/ui/load-error";
import { PageHeader } from "@/components/ui/page-header";
import { api } from "@/lib/api";
import { recentTransitions } from "@/lib/incident-pages";
import { unwrap } from "@/lib/queries";
import { formatDateTime } from "@/lib/utils";

export default function IncidentPage() {
  const { id } = useParams<{ id: string }>();
  return (
    <IncidentReviewGate>
      <Incident id={id} />
    </IncidentReviewGate>
  );
}

function Incident({ id }: { id: string }) {
  const params = { path: { id } };
  const receipt = useQuery({
    queryKey: ["incidents", id, "receipt"],
    queryFn: async () => {
      const result = await api.GET("/api/v1/incidents/{id}/report", { params });
      return result.response.status === 404 ? null : unwrap(result);
    },
    refetchInterval: 15_000,
  });
  const history = useInfiniteQuery({
    queryKey: ["incidents", id, "history"],
    initialPageParam: undefined as number | undefined,
    queryFn: async ({ pageParam }) => recentTransitions(unwrap(await api.GET("/api/v1/incidents/{id}/history", {
      params: { path: { id }, query: { recent: true, before: pageParam } },
    })), pageParam),
    getNextPageParam: (page) => page.length === 100 ? page.at(-1)?.version : undefined,
    refetchInterval: 15_000,
  });
  const item = receipt.data;
  return (
    <div className="max-w-3xl space-y-6 [overflow-wrap:anywhere]">
      <PageHeader title="Incident evidence" back={{ href: "/work/kubernetes/incidents", label: "Incident review" }}
        description="An inbox receipt confirms delivery. Check the incident history for recovery." />
      {receipt.isError ? <LoadError title="Could not verify the receipt" query={receipt} /> :
        receipt.isPending ? <p role="status">Checking delivery…</p> :
        !item ? <Callout tone="info" title="No confirmed Deployment report">Delivery is unknown or no report was requested.</Callout> :
        <article className="space-y-5 rounded-xl border p-4 sm:p-6">
          <h2 className="text-lg font-semibold">{item.report.title}</h2>
          <p>Accepted by the internal inbox at {formatDateTime(item.acceptedAt)}</p>
          {!item.provenanceVerified || !item.assessment ?
            <Callout tone="warning" title="Historical content check only">The original delivery context could not be verified.</Callout> :
            <Callout tone={item.assessment.partial ? "warning" : "info"} title={item.assessment.partial ? "Partial assessment" : "Sampled container covered"}>
              {item.assessment.partial && <p>Missing or incomplete evidence · {item.assessment.missing.join(", ")}</p>}
              <p>Replayed from stored evidence. This does not confirm recovery.</p>
            </Callout>}
          {item.report.sections.map((s) => (
            <section key={s.heading}>
              <h3 className="font-medium">{s.heading}</h3>
              <p className="whitespace-pre-line text-sm text-muted-foreground">{s.body}</p>
            </section>
          ))}
          <details className="break-all text-sm">
            <summary className="cursor-pointer">Verify receipt and worker evidence</summary>
            <p className="mt-3">Receipt {item.receiptId}</p>
            <p>Digest {item.digest}</p>
            <p>Deployment UID {item.targetUid}</p>
            <p>Worker {item.worker} · {item.collector}</p>
            <pre className="mt-2 whitespace-pre-wrap break-all rounded-lg bg-muted p-3">{JSON.stringify({ declaredBuild: item.declaredBuild, evidence: item.evidence }, null, 2)}</pre>
          </details>
        </article>}
      <h2 className="font-semibold">Incident history · newest first</h2>
      {history.isError ? <LoadError title="Could not load history" query={history} /> :
        history.isPending ? <p role="status">Loading history…</p> :
        <ol className="space-y-3">
          {history.data.pages.flat().map((event) => (
            <li className="border-l-2 pl-3" key={event.version}>
              <p>{event.phase} · {event.severity}</p>
              <p className="text-sm text-muted-foreground">{formatDateTime(event.recordedAt)} · Observation {event.observedSequence}</p>
            </li>
          ))}
        </ol>}
      {history.hasNextPage && <Button variant="outline" disabled={history.isFetchingNextPage} onClick={() => history.fetchNextPage()}>Load older history</Button>}
    </div>
  );
}
