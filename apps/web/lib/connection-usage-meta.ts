/**
 * Words and links for what uses a connection, kept apart from the query hook so
 * `node --test` can load them.
 */
import { plural } from "./plural.ts";

export interface ConnectionUser {
  kind: string;
  id: string;
  name: string;
  /** For an agent: what it asks for through this connection. */
  capabilities?: string[];
  /** Where the user is shown, or null when the web app has no page for it. */
  href: string | null;
}

export interface ConnectionUsers {
  users: ConnectionUser[];
  /** Users the viewer may not see: counted, never named. */
  hidden: number;
}

/** Every kind the API lists, singular and plural, in the order a summary names them. */
const KINDS: Record<string, { one: string; many: string }> = {
  agent: { one: "agent", many: "agents" },
  agent_team: { one: "agent team", many: "agent teams" },
  environment: { one: "variable set", many: "variable sets" },
  worker_profile: { one: "worker setup", many: "worker setups" },
  responsibility: { one: "responsibility", many: "responsibilities" },
};

/**
 * The page that shows a user of a connection. Responsibilities have no page in the web
 * app, so they are named without a link.
 */
export function connectionUserHref(user: { kind: string; id: string }): string | null {
  if (user.kind === "agent") return `/agents/${user.id}`;
  if (user.kind === "agent_team") return `/agent-teams/${user.id}`;
  if (user.kind === "environment") return `/environments/${user.id}`;
  if (user.kind === "worker_profile") return "/workers";
  return null;
}

/** "2 agents, 1 variable set" (plus "1 you cannot see"), or "Not used". */
export function connectionUsageSummary({ users, hidden }: ConnectionUsers): string {
  const parts = Object.entries(KINDS)
    .map(([kind, word]) => {
      const count = users.filter((user) => user.kind === kind).length;
      return count ? plural(count, word.one, word.many) : null;
    })
    .filter(Boolean);
  if (hidden) parts.push(`${hidden} you cannot see`);
  return parts.length ? parts.join(", ") : "Not used";
}

/**
 * What an agent asks for that a connection's list leaves out. A connection without a list
 * has no limit, so nothing is left out.
 */
export function refusedCapabilities(asked: readonly string[], allowed: readonly string[]): string[] {
  return allowed.length ? asked.filter((id) => !allowed.includes(id)) : [];
}

/** The agents that get less than they ask for under `allowed`, by name. */
export function limitedAgents(
  users: readonly ConnectionUser[],
  allowed: readonly string[],
): { user: ConnectionUser; refused: string[] }[] {
  return users
    .filter((user) => user.kind === "agent")
    .map((user) => ({ user, refused: refusedCapabilities(user.capabilities ?? [], allowed) }))
    .filter((item) => item.refused.length > 0);
}

export function kindWord(kind: string): string {
  return KINDS[kind]?.one ?? kind.replace(/_/g, " ");
}
