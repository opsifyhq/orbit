"use client";

import Link from "next/link";
import { useInfiniteQuery } from "@tanstack/react-query";
import { RoleGate } from "@/components/role-gate";
import { Button } from "@/components/ui/button";
import { LoadError } from "@/components/ui/load-error";
import { PageHeader } from "@/components/ui/page-header";
import { api } from "@/lib/api";
import { unwrap } from "@/lib/queries";
import { formatDateTime } from "@/lib/utils";

export default function IncidentsPage() {
  return (
    <RoleGate permission="audit:read" action="review incidents">
      <Incidents />
    </RoleGate>
  );
}

function Incidents() {
  const list = useInfiniteQuery({
    queryKey: ["incidents", "review"],
    initialPageParam: undefined as string | undefined,
    queryFn: async ({ pageParam }) =>
      unwrap(await api.GET("/api/v1/incidents", { params: { query: { after: pageParam } } })),
    getNextPageParam: (page) => page.length === 100 ? page.at(-1)?.id : undefined,
    refetchInterval: 30_000,
  });
  const incidents = list.data?.pages.flat().sort((a, b) => b.recordedAt.localeCompare(a.recordedAt));
  return (
    <div className="max-w-3xl space-y-5">
      <PageHeader title="Incident review" back={{ href: "/work/kubernetes", label: "Namespace access" }}
        description="Review the incident history and check whether a Deployment report reached the internal inbox." />
      {list.isError ? <LoadError title="Could not load incidents" query={list} /> :
        list.isPending ? <p role="status">Loading incidents…</p> :
        !incidents?.length ? <p>No incidents recorded.</p> :
        <ul className="divide-y rounded-xl border">
          {incidents.map((i) => (
            <li key={i.id}>
              <Link className="block space-y-1 p-4 hover:bg-muted" href={`/work/kubernetes/incidents/${i.id}`}>
                <p className="font-medium">{i.severity} · {i.phase} · Occurrence {i.occurrence}</p>
                <p className="break-all text-sm text-muted-foreground">Source {i.sourceId}</p>
                <p className="text-sm">{formatDateTime(i.recordedAt)}</p>
              </Link>
            </li>
          ))}
        </ul>}
      {list.hasNextPage && <Button variant="outline" disabled={list.isFetchingNextPage} onClick={() => list.fetchNextPage()}>Load more incidents</Button>}
    </div>
  );
}
