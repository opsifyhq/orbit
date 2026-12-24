import { Badge } from "@/components/ui/badge";
import { Status, agentStatusMeta, executionStatusMeta, type StatusMeta } from "@/components/ui/status";
import { isTerminalStatus } from "@/lib/utils";

export const WAITING_FOR_APPROVAL: StatusMeta = { label: "Waiting for approval", tone: "warning", shape: "paused" };

export function ExecutionStatusBadge({
  status,
  waitingForApproval = false,
  className,
  hideLabel,
}: {
  status: string;
  /** It waits for a person. A worker keeps such a run, and its team's run, "running". */
  waitingForApproval?: boolean;
  className?: string;
  hideLabel?: boolean;
}) {
  const waits = waitingForApproval && !isTerminalStatus(status);
  return (
    <Status meta={waits ? WAITING_FOR_APPROVAL : executionStatusMeta(status)} className={className} hideLabel={hideLabel} />
  );
}

export function AgentStatusBadge({
  status,
  className,
  hideLabel,
}: {
  status: string;
  className?: string;
  hideLabel?: boolean;
}) {
  return <Status meta={agentStatusMeta(status)} className={className} hideLabel={hideLabel} />;
}

/** How real a harness adapter is. Honest by contract: see AGENTS.md rule 6. */
export function ImplementationBadge({ status }: { status: string }) {
  const variant =
    status === "available" ? "success" : status === "scaffolded" ? "warning" : "outline";
  return (
    <Badge variant={variant} className="capitalize">
      {status}
    </Badge>
  );
}
