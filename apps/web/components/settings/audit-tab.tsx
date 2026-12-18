"use client";

import { useState } from "react";

import { LearnMore, ListSkeleton } from "@/components/settings/shared";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { EmptyState } from "@/components/ui/empty-state";
import { Field } from "@/components/ui/field";
import { Section } from "@/components/ui/section";
import { Select } from "@/components/ui/select";
import {
  AUDIT_AREAS,
  auditActionLabel,
  auditMetadataText,
  auditTargetLabel,
  auditTargetTypeLabel,
} from "@/lib/audit";
import { humanizeIdentifier } from "@/lib/presentation";
import { useAuditLogs } from "@/lib/queries";
import type { AuditLogRecord } from "@/lib/types";
import { formatDateTime, titleCase } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

/** Who changed what in this organization, newest first, filterable by kind of change. */
export function AuditTab() {
  const [area, setArea] = useState("");
  const audit = useAuditLogs({ area });
  const entries = audit.data?.pages.flatMap((page) => page.items) ?? [];

  return (
    <Section
      title="Audit log"
      description={
        <>
          Who changed what in this organization, newest first. Every entry is a recorded
          audit action; open Details for the full target, request id, IP and metadata.{" "}
          <LearnMore doc="guide/settings#audit-log" />
        </>
      }
    >
      <div className="mb-3">
        <Field label="Show" htmlFor="audit-area">
          <Select
            id="audit-area"
            className="sm:max-w-xs"
            value={area}
            onChange={(event) => setArea(event.target.value)}
          >
            <option value="">All activity</option>
            {AUDIT_AREAS.map((option) => (
              <option key={option.value} value={option.value}>
                {option.label}
              </option>
            ))}
          </Select>
        </Field>
      </div>
      {audit.isLoading ? (
        <ListSkeleton rows={5} />
      ) : audit.isError && !entries.length ? (
        <Callout tone="danger" title="Could not load the audit log">
          {errorMessage(audit.error)}
        </Callout>
      ) : entries.length ? (
        <>
          <Card className="overflow-hidden">
            {entries.map((entry) => (
              <AuditRow key={entry.id} entry={entry} />
            ))}
          </Card>
          {audit.hasNextPage ? (
            <div className="mt-3 flex justify-center">
              <Button
                variant="outline"
                className="w-full sm:w-auto"
                loading={audit.isFetchingNextPage}
                onClick={() => void audit.fetchNextPage()}
              >
                Load older activity
              </Button>
            </div>
          ) : null}
          {audit.isFetchNextPageError ? (
            <Callout tone="danger" title="Could not load older activity" className="mt-3">
              {errorMessage(audit.error)}
            </Callout>
          ) : null}
        </>
      ) : (
        <EmptyState
          title={area ? "No activity of this kind" : "No activity yet"}
          description={
            area
              ? "Choose another kind of activity, or All activity."
              : "Changes to agents, connections, people, roles and tokens appear here."
          }
        />
      )}
    </Section>
  );
}

function AuditRow({ entry }: { entry: AuditLogRecord }) {
  const target = auditTargetLabel(entry);
  const metadata = auditMetadataText(entry.metadata);
  return (
    <div className="border-b px-4 py-3 last:border-b-0 sm:px-5">
      <div className="flex flex-col gap-0.5 sm:flex-row sm:items-baseline sm:justify-between sm:gap-4">
        <div className="min-w-0">
          <p className="break-words text-sm font-medium" title={entry.action}>
            {auditActionLabel(entry.action, humanizeIdentifier, entry.targetType)}
            {target ? <span className="font-normal text-muted-foreground">: {target}</span> : null}
          </p>
          <p className="break-words text-[13px] text-muted-foreground">
            By {entry.actorEmail ?? titleCase(entry.actorType)}
            {entry.targetType ? `, on ${auditTargetTypeLabel(entry.targetType)}` : ""}
          </p>
        </div>
        <time dateTime={entry.createdAt} className="shrink-0 text-[13px] text-muted-foreground">
          {formatDateTime(entry.createdAt)}
        </time>
      </div>
      <details className="mt-1 text-[13px]">
        <summary className="cursor-pointer text-muted-foreground hover:text-foreground">Details</summary>
        <dl className="mt-2 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1">
          <dt className="text-muted-foreground">Action</dt>
          <dd className="break-all font-mono">{entry.action}</dd>
          {entry.targetId ? (
            <>
              <dt className="text-muted-foreground">Target id</dt>
              <dd className="break-all font-mono">{entry.targetId}</dd>
            </>
          ) : null}
          {entry.requestId ? (
            <>
              <dt className="text-muted-foreground">Request id</dt>
              <dd className="break-all font-mono">{entry.requestId}</dd>
            </>
          ) : null}
          {entry.ipAddress ? (
            <>
              <dt className="text-muted-foreground">IP address</dt>
              <dd className="break-all font-mono">{entry.ipAddress}</dd>
            </>
          ) : null}
        </dl>
        {metadata ? (
          <pre className="mt-2 max-h-60 overflow-auto rounded-md bg-muted p-2 font-mono text-xs">{metadata}</pre>
        ) : null}
      </details>
    </div>
  );
}
