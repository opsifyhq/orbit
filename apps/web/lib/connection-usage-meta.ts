/**
 * Words and links for what uses a connection, kept apart from the query hook so
 * `node --test` can load them.
 */
import { plural } from "./plural.ts";

export interface ConnectionUser {
  kind: string;
  id: string;
  name: string;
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
  environment: { one: "environment mapping", many: "environment mappings" },
  worker_profile: { one: "worker profile", many: "worker profiles" },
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

/** "2 agents, 1 environment mapping" (plus "1 you cannot see"), or "Not used". */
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

export function kindWord(kind: string): string {
  return KINDS[kind]?.one ?? kind.replace(/_/g, " ");
}
