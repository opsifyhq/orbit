import { useCallback, useMemo } from "react";
import { useQuery } from "@tanstack/react-query";

import { api } from "@/lib/api";
import { queryKeys } from "@/lib/query-keys";
import { unwrap } from "@/lib/queries";
import type { components } from "@orbit/api-client";

type Usage = components["schemas"]["ConnectionUsage"];
type User = components["schemas"]["ConnectionUser"];

export interface ConnectionUser {
  kind: string;
  id: string;
  name: string;
  href: string;
}

export interface ConnectionUsers {
  users: ConnectionUser[];
  /** Users the viewer may not see: counted, never named. */
  hidden: number;
}

const EMPTY: ConnectionUsers = { users: [], hidden: 0 };

function href(user: User): string {
  if (user.kind === "agent") return `/agents/${user.id}`;
  if (user.kind === "agent_team") return `/agent-teams/${user.id}`;
  if (user.kind === "environment") return `/environments/${user.id}`;
  return "/workers";
}

/**
 * What uses each connection: agents (current version), agent teams, environment mappings
 * and worker profiles. The same sources the delete check refuses on.
 */
export function useConnectionUsage() {
  const query = useQuery<Usage[]>({
    // Under the "connections" prefix, so every connection change refreshes it.
    queryKey: [...queryKeys.connections, "usage"],
    queryFn: async () => unwrap(await api.GET("/api/v1/connections/usage")),
    staleTime: 30_000,
  });
  const byId = useMemo(() => {
    const map = new Map<string, ConnectionUsers>();
    for (const row of query.data ?? []) {
      map.set(row.connectionId, {
        users: row.usedBy.map((user) => ({ ...user, href: href(user) })),
        hidden: row.hidden,
      });
    }
    return map;
  }, [query.data]);
  const usersOf = useCallback((id: string) => byId.get(id) ?? EMPTY, [byId]);
  return {
    usersOf,
    /** False while loading or after a failed load: "Not used" cannot be claimed then. */
    isKnown: query.isSuccess,
    isError: query.isError,
    isFetching: query.isFetching,
    refetch: () => void query.refetch(),
  };
}

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;

const KIND_WORD: Record<string, string> = {
  agent: "agent",
  agent_team: "agent team",
  environment: "environment mapping",
  worker_profile: "worker profile",
};

/** "2 agents, 1 environment mapping" (plus "1 you cannot see"), or "Not used". */
export function connectionUsageSummary({ users, hidden }: ConnectionUsers): string {
  const parts = Object.entries(KIND_WORD)
    .map(([kind, word]) => {
      const count = users.filter((user) => user.kind === kind).length;
      return count ? plural(count, word) : null;
    })
    .filter(Boolean);
  if (hidden) parts.push(`${hidden} you cannot see`);
  return parts.length ? parts.join(", ") : "Not used";
}

export function kindWord(kind: string): string {
  return KIND_WORD[kind] ?? kind.replace(/_/g, " ");
}
