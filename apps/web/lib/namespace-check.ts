import type { ConnectionView } from "./types.ts";

const required = ["deployments.get", "pods.list", "events.list"];
const reads = new Set([...required, "pods.get", "replicasets.list", "pods.revision_signals", "workloads.inventory", "deployments.inventory"]);
const resources = new Set(["deployments", "pods", "events", "replicasets", "pods/log"]);
const label = /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/;

export function deploymentName(value: string) {
  return value.length <= 253 && value.split(".").every((part) => part.length <= 63 && label.test(part));
}

function list(value: unknown): string[] | null {
  if (value == null) return [];
  return Array.isArray(value) && value.every((part) => typeof part === "string") ? value : null;
}

// A local preview of declarations. This grants no authority and does not
// predict the effective RBAC of the identity behind a connection.
export function namespaceCheck(connection: Pick<ConnectionView, "config" | "scopes" | "status" | "hasCredential" | "connectorSlug">) {
  const config = connection.config as Record<string, unknown> | null;
  const names = list(config?.namespaces);
  const fallback = config?.defaultNamespace;
  const candidates = names?.length === 0 && typeof fallback === "string" ? [fallback] : names;
  const namespaces = candidates?.every((n) => n.length <= 63 && label.test(n)) ? [...new Set(candidates)] : [];
  const allowed = list(config?.allowedResources);
  const problems: string[] = [];
  if (connection.connectorSlug !== "kubernetes" || connection.status !== "active" || !connection.hasCredential)
    problems.push("Choose an active Kubernetes connection with a dedicated reader credential.");
  if (!namespaces.length) problems.push("Name the permitted namespaces explicitly. A wildcard cannot limit this check.");
  if (connection.scopes.some((s) => !reads.has(s)) || !allowed || allowed.some((resource) => !resources.has(resource)))
    problems.push("Use a separate reader with only Deployment, ReplicaSet, pod and event reads. Remove unrelated grants from that reader.");
  const missing = required.filter((s) => !connection.scopes.includes(s) || !allowed?.includes(s.split(".")[0]!));
  if (missing.length) problems.push("Missing read access for " + missing.join(", ") + ".");
  const signals = connection.scopes.includes("pods.revision_signals");
  const logAccess = !!allowed?.includes("pods/log");
  if (signals !== logAccess) problems.push("Pair revision signals with pods/log access, or remove both.");
  return { namespaces, problems, logs: signals && logAccess };
}

export function observationLabel(state: {
  active: boolean; fresh: boolean; available?: number | null; desired?: number | null;
}) {
  if (!state.active) return "Observation is paused or no longer permitted";
  if (!state.fresh || state.available == null || !state.desired) return "No fresh readiness evidence";
  return state.available < state.desired ? "Fewer replicas available than requested" : "Requested replicas available at last observation";
}
