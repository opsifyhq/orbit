"use client";

import Link from "next/link";

import { useCan } from "@/components/role-gate";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { LoadError } from "@/components/ui/load-error";
import { Skeleton } from "@/components/ui/skeleton";
import { LinkOutputDialog } from "./link-output-dialog";
import { eventsLabel, kindLabel, outputAgentIds, sendsFor } from "@/lib/output-meta";
import type { useOutputs } from "@/lib/queries";

/**
 * Outputs that send for one agent or team, also those for every agent. They are ordinary Output resources; this card only
 * makes the link discoverable from the resource itself.
 */
export function LinkedOutputs({
  query,
  scope,
  id,
}: {
  query: ReturnType<typeof useOutputs>;
  scope: "agent" | "team";
  id: string;
}) {
  const outputs = query.data ?? [];
  const linked = outputs.filter((output) => sendsFor(output, scope, id));
  // Notifications are created and linked by roles that can change settings.
  const canManage = useCan("settings:write");
  const addHref = `/outputs/new?${scope === "agent" ? "agent" : "team"}=${id}`;
  return (
    <Card>
      <CardHeader className="flex-row flex-wrap items-center justify-between gap-2 space-y-0">
        <CardTitle as="h2">Notifications</CardTitle>
        <div className="flex items-center gap-3 text-[13px] font-medium">
          {canManage.allowed ? (
            <>
              <Link href={addHref} className="text-primary underline-offset-4 hover:underline">
                Add notification
              </Link>
              {query.data ? <LinkOutputDialog outputs={outputs} scope={scope} id={id} /> : null}
            </>
          ) : null}
          <Link href="/outputs" className="text-muted-foreground underline-offset-4 hover:underline">
            {canManage.allowed ? "Manage" : "View all"}
          </Link>
        </div>
      </CardHeader>
      <CardContent>
        {query.isLoadingError ? (
          <LoadError title="Notifications could not be loaded" query={query} />
        ) : !query.data ? (
          <Skeleton className="h-10" />
        ) : linked.length ? (
          <ul className="divide-y">
            {linked.map((output) => (
              <li key={output.id} className="flex flex-wrap items-center justify-between gap-2 py-2 first:pt-0 last:pb-0">
                <Link href={`/outputs/${output.id}`} className="truncate text-sm font-medium hover:underline">
                  {output.name}
                </Link>
                <span className="flex items-center gap-2 text-[13px] text-muted-foreground">
                  <Badge variant="outline">{kindLabel(output.kind)}</Badge>
                  {scope === "agent" && !outputAgentIds(output).length ? <Badge variant="outline">Every agent</Badge> : null}
                  <span>{eventsLabel(output.events)}</span>
                  {!output.enabled ? <Badge variant="secondary">Off</Badge> : null}
                </span>
              </li>
            ))}
          </ul>
        ) : (
          <p className="text-sm text-muted-foreground">
            Nothing is notified when this {scope === "agent" ? "agent" : "team"} finishes.
            {canManage.allowed || canManage.loading ? null : ` ${canManage.reason("add notifications")}`}
          </p>
        )}
      </CardContent>
    </Card>
  );
}
