import type { StatusMeta } from "@/components/ui/status";
import { api } from "@/lib/api";
import { unwrap, useConnections } from "@/lib/queries";
import type { ConnectionView } from "@/lib/types";
import { connectionHealth } from "@/lib/connection-list";
import type { NewItemAccess } from "./resource-save";

export type Capability = { id: string; name: string; effect: string };

export type ConfigProperty = {
  type?: string;
  title?: string;
  description?: string;
  default?: unknown;
  format?: string;
};

export type ConfigSchema = {
  properties?: Record<string, ConfigProperty>;
  required?: string[];
};

/** Connectors whose address is a URL field instead of schema properties. */
export const URL_CONNECTORS = ["gitlab", "webhook"];

export { connectionHealth, type ConnectionHealth } from "@/lib/connection-list";

export function connectionStatus(
  connection: Pick<ConnectionView, "status" | "lastCheckedAt">,
): StatusMeta {
  const health = connectionHealth(connection);
  // Expired and revoked are the only statuses that stop an agent using the connection.
  if (health === "blocked") {
    return { label: connection.status === "revoked" ? "Revoked" : "Expired", tone: "danger", shape: "slash" };
  }
  if (health === "connected") return { label: "Connected", tone: "success", shape: "solid" };
  // Degraded, not broken: agents can still use a connection whose last check failed.
  if (health === "error") return { label: "Check failed", tone: "warning", shape: "cross" };
  return { label: "Not checked", tone: "neutral", shape: "ring" };
}

/** Two letters for a service without a logo: the capitals of its name, so GitHub is GH and GitLab GL. */
export function initials(name: string): string {
  const capitals = name.replace(/[^A-Z]/g, "");
  return capitals.length >= 2 ? capitals.slice(0, 2) : name.slice(0, 2);
}

/** Which token to make for a service, and what it needs. */
export const CREDENTIAL_HELP: Record<string, string> = {
  github:
    "A fine-grained personal access token for the repositories agents may use. Reading needs read access to Contents, Issues and Pull requests; changing them needs read and write.",
  gitlab:
    "A project, group or personal access token. Reading needs the read_api scope. Changing issues or merge requests needs api, and pushing code also write_repository, with at least the Developer role.",
};

export const EFFECT_GROUPS: Array<{ tone: "safe" | "write" | "external"; title: string; hint: string }> = [
  { tone: "safe", title: "Read only", hint: "Look things up. Nothing changes." },
  { tone: "write", title: "Change data", hint: "Create or update records in the service, such as issues and comments." },
  { tone: "external", title: "Publish or send", hint: "Push a branch, open or merge a request, send a message. Others notice it right away." },
];

export function defaultConfig(slug: string): Record<string, unknown> {
  if (slug === "github") return { baseUrl: "https://api.github.com" };
  if (slug === "gitlab") return { baseUrl: "https://gitlab.com/api/v4", cloneBaseUrl: "https://gitlab.com" };
  if (slug === "webhook") return { url: "" };
  return {};
}

export function urlError(url: string): string | null {
  const clean = url.trim();
  if (!clean) return null;
  return /^https?:\/\/[^\s/]+/.test(clean) ? null : "Use a full URL starting with https:// or http://.";
}

export interface ConnectionInput {
  connectorSlug: string;
  name: string;
  credential?: string;
  scopes: string[];
  config: Record<string, unknown>;
}

export async function createConnection(input: ConnectionInput, access?: NewItemAccess) {
  return unwrap(await api.POST("/api/v1/connections", { params: { query: access }, body: input }));
}

/** `startedFrom`: the `updatedAt` the edit started from; a save based on an older one is refused. */
export async function updateConnection(id: string, input: ConnectionInput, startedFrom?: string | null) {
  const { name, scopes, config, credential } = input;
  return unwrap(
    await api.PATCH("/api/v1/connections/{connection_id}", {
      params: { path: { connection_id: id } },
      body: {
        name,
        scopes,
        config,
        ...(credential ? { credential } : {}),
        expectedUpdatedAt: startedFrom ?? undefined,
      },
    }),
  );
}

/** One connection, read from the list (the API has no single-connection GET). */
export function useConnection(id: string | undefined) {
  const connections = useConnections();
  return {
    ...connections,
    data: connections.data?.find((connection) => connection.id === id),
  };
}

export { allowedKubernetesResources, kubernetesResources } from "@/lib/kubernetes-resources";
