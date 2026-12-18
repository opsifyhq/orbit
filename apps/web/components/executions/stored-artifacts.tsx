"use client";

import Link from "next/link";
import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Copy } from "lucide-react";
import { toast } from "sonner";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { DescriptionList } from "@/components/ui/description-list";
import { Disclosure } from "@/components/ui/disclosure";
import { Markdown } from "@/components/ui/markdown";
import { Skeleton } from "@/components/ui/skeleton";
import { api } from "@/lib/api";
import {
  artifactKindLabel,
  artifactState,
  formatBytes,
  readArtifact,
  type ArtifactContent,
  type CheckResult,
  type Severity,
} from "@/lib/artifact";
import { copyText } from "@/lib/browser";
import { queryKeys, unwrap } from "@/lib/queries";
import { formatDateTime, titleCase } from "@/lib/utils";
import { errorMessage, type components } from "@orbit/api-client";

type Artifact = components["schemas"]["Artifact"];

/**
 * What a run stored (ADR 0029): the content, where it came from and whether it still is
 * what was stored. Left out for a run that stored nothing, which is most of them.
 */
export function StoredArtifacts({ executionId, active }: { executionId: string; active: boolean }) {
  const list = useQuery({
    queryKey: [...queryKeys.executionArtifacts(executionId), active],
    queryFn: async () =>
      unwrap(
        await api.GET("/api/v1/executions/{execution_id}/artifacts", {
          params: { path: { execution_id: executionId } },
        }),
      ),
    // The key changes once when the run ends, to read what it stored last.
    placeholderData: (previous) => previous,
    refetchInterval: active ? 10_000 : false,
  });
  if (!list.data) {
    return list.isError ? (
      <Callout
        tone="danger"
        title="Stored artifacts did not load"
        action={
          <Button size="sm" variant="outline" onClick={() => void list.refetch()}>
            Retry
          </Button>
        }
      >
        {errorMessage(list.error)}
      </Callout>
    ) : null;
  }
  if (!list.data.length) return null;
  return (
    <Card className="overflow-hidden">
      <CardHeader>
        <CardTitle as="h2">Stored artifacts</CardTitle>
        <p className="text-[13px] text-muted-foreground">
          Written by the agent. ORBIT records where each came from and does not check that what it says is true.
        </p>
      </CardHeader>
      <CardContent>
        <ul className="space-y-2">
          {list.data.map((artifact) => (
            <li key={artifact.id}>
              <ArtifactRow artifact={artifact} />
            </li>
          ))}
        </ul>
      </CardContent>
    </Card>
  );
}

function ArtifactRow({ artifact }: { artifact: Artifact }) {
  const [open, setOpen] = useState(false);
  const state = artifactState(artifact);
  return (
    <Disclosure
      open={open}
      onOpenChange={setOpen}
      title={<span className="break-all">{artifact.name}</span>}
      summary={
        <>
          {artifactKindLabel(artifact.kind)} · {formatBytes(artifact.sizeBytes)}{" "}
          {state === "revoked" ? (
            <Badge variant="destructive" className="ml-1">
              Revoked
            </Badge>
          ) : state === "expired" ? (
            <Badge variant="secondary" className="ml-1">
              Expired
            </Badge>
          ) : null}
        </>
      }
    >
      <ArtifactDetail artifact={artifact} />
    </Disclosure>
  );
}

function ArtifactDetail({ artifact: listed }: { artifact: Artifact }) {
  const detail = useQuery({
    queryKey: ["artifact", listed.id, listed.revokedAt ?? null, listed.expiredAt ?? null],
    queryFn: async () =>
      unwrap(
        await api.GET("/api/v1/artifacts/{artifact_id}", { params: { path: { artifact_id: listed.id } } }),
      ),
  });
  const artifact = detail.data?.artifact ?? listed;
  const state = artifactState(artifact, detail.data?.digestMatches);
  return (
    <>
      {detail.isPending ? (
        <div role="status" aria-label="Loading the artifact">
          <Skeleton className="h-24 w-full" />
        </div>
      ) : detail.isError ? (
        <Callout
          tone="danger"
          title="The artifact did not load"
          action={
            <Button size="sm" variant="outline" onClick={() => void detail.refetch()}>
              Retry
            </Button>
          }
        >
          {errorMessage(detail.error)}
        </Callout>
      ) : state === "revoked" ? (
        <Callout tone="warning" title="Revoked: its content is gone">
          {formatDateTime(artifact.revokedAt)}
          {artifact.revokedReason ? `: ${artifact.revokedReason}` : null}
        </Callout>
      ) : state === "expired" ? (
        <Callout tone="info" title="Expired: its content was removed because of its age">
          {formatDateTime(artifact.expiredAt)}
        </Callout>
      ) : state === "changed" ? (
        <Callout tone="danger" title="Not shown: the content is not what was stored">
          Its bytes no longer have the digest they were stored with.
        </Callout>
      ) : (
        <ArtifactBody artifact={artifact} content={detail.data.content} />
      )}
      <section aria-label={`Where ${artifact.name} came from`} className="border-t pt-4">
        <h3 className="mb-2 text-sm font-semibold">Where it came from</h3>
        <DescriptionList
          items={[
            { label: "Stored", value: formatDateTime(artifact.createdAt) },
            { label: "Type", value: `${artifactKindLabel(artifact.kind)}, version ${artifact.version}` },
            {
              label: "Agent",
              value: (
                <Link href={`/agents/${artifact.agentId}`} className="text-primary hover:underline">
                  Open agent
                </Link>
              ),
            },
            artifact.teamRunId && {
              label: "Team run",
              value: (
                <Link href={`/agent-teams/runs/${artifact.teamRunId}`} className="text-primary hover:underline">
                  Open team run
                </Link>
              ),
            },
            artifact.stepNode && {
              label: "Step",
              value: `${artifact.stepNode}${artifact.stepAttempt ? `, run ${artifact.stepAttempt}` : ""}`,
            },
            artifact.responsibilityId && {
              label: "Responsibility",
              value: artifact.responsibilityId,
              mono: true,
            },
            artifact.responsibilityVersion && {
              label: "Responsibility version",
              value: artifact.responsibilityVersion,
            },
            artifact.workId && { label: "Work", value: artifact.workId, mono: true },
            artifact.workAttempt && { label: "Work attempt", value: artifact.workAttempt, mono: true },
            detail.data && {
              label: "Digest check",
              value:
                state === "stored"
                  ? "Matches what was stored"
                  : state === "revoked" || state === "expired"
                    ? "Nothing left to check"
                    : "Does not match",
            },
            artifact.revokedBy && { label: "Revoked by", value: artifact.revokedBy, mono: true },
            { label: "SHA-256", value: artifact.digest, mono: true },
          ]}
        />
      </section>
    </>
  );
}

function ArtifactBody({ artifact, content }: { artifact: Artifact; content: unknown }) {
  const read = readArtifact(artifact.kind, artifact.version, content);
  const json = JSON.stringify(content, null, 2) ?? "";
  return (
    <div className="space-y-3">
      <div className="max-h-[520px] overflow-auto" tabIndex={0} role="region" aria-label={`Content of ${artifact.name}`}>
        {read ? <Content content={read} /> : <pre className="code-block">{json}</pre>}
      </div>
      <Button
        size="sm"
        variant="outline"
        onClick={async () => {
          if (await copyText(json)) toast.success("Artifact copied as JSON");
          else toast.error("Copying is not available in this browser");
        }}
      >
        <Copy />
        Copy as JSON
      </Button>
    </div>
  );
}

const SEVERITY_TONE: Record<Severity, "destructive" | "warning" | "secondary"> = {
  critical: "destructive",
  high: "destructive",
  medium: "warning",
  low: "secondary",
  info: "secondary",
};

const RESULT: Record<CheckResult, { label: string; tone: "success" | "destructive" | "secondary" }> = {
  passed: { label: "Passed", tone: "success" },
  failed: { label: "Failed", tone: "destructive" },
  not_run: { label: "Not run", tone: "secondary" },
};

function Content({ content }: { content: ArtifactContent }) {
  switch (content.kind) {
    case "report":
      return (
        <article className="space-y-4">
          <h3 className="break-words text-[15px] font-semibold">{content.title}</h3>
          {content.sections.map((section, index) => (
            <section key={index}>
              <h4 className="mb-1 break-words text-sm font-semibold">{section.heading}</h4>
              <AgentText>{section.body}</AgentText>
            </section>
          ))}
        </article>
      );
    case "finding_set":
      return content.findings.length ? (
        <ul className="divide-y">
          {content.findings.map((finding) => (
            <li key={finding.id} className="space-y-1 py-3 first:pt-0 last:pb-0">
              <p className="flex flex-wrap items-center gap-2 text-sm font-medium">
                <Badge variant={SEVERITY_TONE[finding.severity]}>{titleCase(finding.severity)}</Badge>
                <span className="min-w-0 break-words">{finding.title}</span>
              </p>
              {finding.subject ? (
                <p className="break-words text-[13px] text-muted-foreground">About: {finding.subject}</p>
              ) : null}
              {finding.detail ? <AgentText>{finding.detail}</AgentText> : null}
            </li>
          ))}
        </ul>
      ) : (
        <p className="text-sm text-muted-foreground">It lists no findings.</p>
      );
    case "inventory":
      return content.items.length ? (
        <ul className="divide-y">
          {content.items.map((item, index) => (
            <li key={index} className="space-y-1 py-3 text-sm first:pt-0 last:pb-0">
              <p className="break-words">
                <span className="font-medium">{item.name}</span>{" "}
                <span className="text-muted-foreground">({item.kind})</span>
              </p>
              {item.attributes.length ? (
                <p className="break-words text-[13px] text-muted-foreground">
                  {item.attributes.map(([key, value]) => `${key}: ${value}`).join(" · ")}
                </p>
              ) : null}
            </li>
          ))}
        </ul>
      ) : (
        <p className="text-sm text-muted-foreground">It lists no items.</p>
      );
    case "plan":
      return (
        <div className="space-y-3 text-sm">
          <p className="break-words font-medium">{content.goal}</p>
          <p className="text-[13px] text-muted-foreground">A proposal. Storing it authorizes none of its steps.</p>
          <ol className="list-decimal space-y-2 pl-5">
            {content.steps.map((step) => (
              <li key={step.id} className="break-words">
                {step.action}
                <span className="block text-[13px] text-muted-foreground">
                  {step.id}
                  {step.after.length ? `, after ${step.after.join(", ")}` : null}
                </span>
              </li>
            ))}
          </ol>
        </div>
      );
    case "verification_result":
      return (
        <div className="space-y-3">
          <p className="break-words text-sm font-medium">{content.subject}</p>
          <p className="text-[13px] text-muted-foreground">The agent&apos;s account, not ORBIT&apos;s decision.</p>
          <ul className="divide-y">
            {content.checks.map((check, index) => (
              <li key={index} className="space-y-1 py-3 first:pt-0 last:pb-0">
                <p className="flex flex-wrap items-center gap-2 text-sm">
                  <Badge variant={RESULT[check.result].tone}>{RESULT[check.result].label}</Badge>
                  <span className="min-w-0 break-words">{check.name}</span>
                </p>
                {check.detail ? <AgentText>{check.detail}</AgentText> : null}
              </li>
            ))}
          </ul>
        </div>
      );
  }
}

/** Agent text as Markdown. An image is named and not loaded: its address is the agent's choice. */
function AgentText({ children }: { children: string }) {
  return (
    <Markdown components={{ img: ({ alt }) => <span className="text-muted-foreground">[image not loaded: {alt || "no description"}]</span> }}>
      {children}
    </Markdown>
  );
}
