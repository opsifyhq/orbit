"use client";

import { Badge } from "@/components/ui/badge";
import { Callout } from "@/components/ui/callout";
import { VisibleText } from "@/components/ui/visible-text";
import { actionRows, approvalArguments, approvalTitle, truncationNotice } from "@/lib/approval-arguments";
import { visibleText } from "@/lib/git-review";
import { brandName, effectLabel, effectTone, humanizeIdentifier } from "@/lib/presentation";
import { startedBy } from "@/lib/run-view";
import { titleCase } from "@/lib/utils";
import type { ApprovalWithExecution } from "@/lib/types";

/** The action and where it happens, for the question that comes before a decision. */
export function ActionSubject({ approval }: { approval: Pick<ApprovalWithExecution, "requestedAction"> }) {
  const action = (approval.requestedAction ?? {}) as { capability?: string; connector?: string; arguments?: unknown };
  const where = actionRows(action.capability, approvalArguments(action).args, false, action.connector)[0];
  return (
    <>
      <span className="block font-medium text-foreground"><VisibleText>{approvalTitle(action)}</VisibleText></span>
      {where ? (
        <span className="block break-words">
          {humanizeIdentifier(where[0])}:{" "}
          <VisibleText>{where[1].length > 120 ? `${where[1].slice(0, 120)}…` : where[1]}</VisibleText>
        </span>
      ) : null}
    </>
  );
}

export function ApprovalDetails({ approval }: { approval: ApprovalWithExecution }) {
  const action = (approval.requestedAction ?? {}) as {
    capability?: string;
    connector?: string;
    connectionName?: string;
    effect?: string;
    arguments?: unknown;
    proposal?: unknown;
    proposalDigest?: unknown;
    consumedAt?: unknown;
    argumentsBytes?: unknown;
    argumentsTruncated?: unknown;
  };
  const shown = approvalArguments(action);
  const args = shown.args;
  const notice = truncationNotice(shown);
  const rows = actionRows(
    action.capability,
    args,
    Boolean(action.proposal && typeof action.proposal === "object"),
    action.connector,
  );
  const tone = effectTone(action.effect);
  const starter = startedBy(approval);
  const task = approval.task?.trim();
  return (
    <div className="space-y-3 rounded-lg border bg-subtle p-3 text-[13px]">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5">
        <Badge variant={tone === "safe" ? "secondary" : "warning"}>
          {effectLabel(action.effect)}
        </Badge>
        <span>
          <span className="text-muted-foreground">Agent</span> <VisibleText>{approval.agentName}</VisibleText>
          {approval.agentVersion ? `, version ${approval.agentVersion}` : ""}
        </span>
        {starter ? (
          <span className="min-w-0 break-words">
            <span className="text-muted-foreground">Started by</span> {starter}
          </span>
        ) : null}
        {action.connectionName ? (
          <span>
            <span className="text-muted-foreground">Connection</span> <VisibleText>{action.connectionName}</VisibleText>
          </span>
        ) : null}
        {action.connector ? (
          <span>
            <span className="text-muted-foreground">Connector</span> {brandName(action.connector)}
          </span>
        ) : null}
      </div>
      {action.connector === "mock" ? (
        <p className="font-medium">Simulated, nothing outside ORBIT changes</p>
      ) : null}
      {task ? (
        <div>
          <p className="text-muted-foreground">Task of the run</p>
          <p className="line-clamp-3 break-words" title={visibleText(task).text}><VisibleText>{task}</VisibleText></p>
        </div>
      ) : null}
      {rows.length ? (
        <dl className="grid gap-x-4 gap-y-1.5 sm:grid-cols-[6rem_minmax(0,1fr)]">
          {rows.map(([label, value]) => (
            <div key={label} className="contents">
              <dt className="text-muted-foreground"><VisibleText>{titleCase(label)}</VisibleText></dt>
              <dd className="break-words font-mono text-xs leading-relaxed"><VisibleText>{value}</VisibleText></dd>
            </div>
          ))}
        </dl>
      ) : null}
      {action.proposal && typeof action.proposal === "object" ? (
        <details>
          <summary className="cursor-pointer">Git proposal and review digest</summary>
          <pre className="code-block mt-1.5 whitespace-pre-wrap break-all">
            <VisibleText>
              {JSON.stringify({ proposal: action.proposal, digest: action.proposalDigest, consumedAt: action.consumedAt }, null, 2)}
            </VisibleText>
          </pre>
        </details>
      ) : null}
      {notice ? (
        <Callout tone="warning" title="Arguments truncated">
          {notice}
        </Callout>
      ) : null}
      {shown.text ? (
        <details open={shown.truncated}>
          <summary className="w-fit cursor-pointer select-none text-muted-foreground hover:text-foreground">
            Full arguments
          </summary>
          <pre
            role="group"
            aria-label="Full arguments"
            tabIndex={0}
            className="code-block mt-1.5 max-h-48 whitespace-pre-wrap break-words bg-card"
          >
            <VisibleText>{shown.text}</VisibleText>
          </pre>
        </details>
      ) : null}
    </div>
  );
}
