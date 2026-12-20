import { useCallback, useMemo } from "react";
import { useQuery } from "@tanstack/react-query";

import { api } from "@/lib/api";
import { queryKeys } from "@/lib/query-keys";
import { unwrap } from "@/lib/queries";
import type { components } from "@orbit/api-client";
import { connectionUserHref, type ConnectionUsers } from "./connection-usage-meta.ts";

export {
  connectionUsageSummary,
  kindWord,
  type ConnectionUser,
  type ConnectionUsers,
} from "./connection-usage-meta.ts";

type Usage = components["schemas"]["ConnectionUsage"];

const EMPTY: ConnectionUsers = { users: [], hidden: 0 };

/**
 * What uses each connection: agents (current version), agent teams, environment mappings,
 * worker profiles and responsibilities. The same sources the delete check refuses on.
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
        users: row.usedBy.map((user) => ({ ...user, href: connectionUserHref(user) })),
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

