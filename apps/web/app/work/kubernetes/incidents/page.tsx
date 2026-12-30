"use client";

import Link from "next/link";
import { useInfiniteQuery } from "@tanstack/react-query";
import { IncidentReviewGate } from "@/components/role-gate";
import { Button } from "@/components/ui/button";
import { LoadError } from "@/components/ui/load-error";
import { PageHeader } from "@/components/ui/page-header";
import { api } from "@/lib/api";
import { recentIncidents } from "@/lib/incident-pages";
import { unwrap } from "@/lib/queries";
import { formatDateTime } from "@/lib/utils";

export default function IncidentsPage() {
  return (
    <IncidentReviewGate>
      <Incidents />
    </IncidentReviewGate>
  );
}

function Incidents() {
  const list = useInfiniteQuery({
    queryKey: ["incidents", "review"],
    initialPageParam: undefined as { beforeTime: string; beforeId: string } | undefined,
    queryFn: async ({ pageParam }) =>
      recentIncidents(unwrap(await api.GET("/api/v1/incidents", { params: { query: { recent: true, ...pageParam } } })), pageParam),
    getNextPageParam: (page) => {
      const last = page.at(-1);
      return page.length === 100 && last ? { beforeTime: last.recordedAt, beforeId: last.id } : undefined;
    },
    refetchInterval: 30_000,
  });
  const incidents = list.data?.pages.flat();
  return (
    <div className="max-w-3xl space-y-5">
      <PageHeader title="Incident review" back={{ href: "/work/kubernetes", label: "Namespace access" }}
        description="Most recently updated first. Open an incident to check its history and report delivery." />
      {list.isError ? <LoadError title="Could not load incidents" query={list} /> :
        list.isPending ? <p role="status">Loading incidents…</p> :
        !incidents?.length ? <p>No incidents recorded.</p> :
        <ul className="divide-y rounded-xl border">
          {incidents.map((i) => (
            <li key={i.id}>
              <Link className="block space-y-1 p-4 hover:bg-muted [overflow-wrap:anywhere]" href={`/work/kubernetes/incidents/${i.id}`}>
                <p className="font-medium">
                  {i.deployment && i.namespace ? `${i.namespace} / ${i.deployment}` : `Source ${i.sourceId}`}
                </p>
                <p className="text-sm">{i.severity} · {i.phase} · Occurrence {i.occurrence}</p>
                <p className="text-sm">{formatDateTime(i.recordedAt)}</p>
              </Link>
            </li>
          ))}
        </ul>}
      {list.hasNextPage && <Button variant="outline" disabled={list.isFetchingNextPage} onClick={() => list.fetchNextPage()}>Load more incidents</Button>}
    </div>
  );
}
