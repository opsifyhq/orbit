import { useCallback, useMemo } from "react";

import { useAgentTeams, useAllAgents } from "@/lib/queries";
import { partialAgents } from "./agent-list.ts";
import { plural } from "./plural.ts";

export interface SkillUser {
  kind: "agent" | "team";
  id: string;
  name: string;
  href: string;
}

/**
 * Who uses each skill, by slug: agents (current version) and agent teams. Only resources
 * the viewer can see are counted.
 */
export function useSkillUsage() {
  const agents = useAllAgents();
  const teams = useAgentTeams();

  const usage = useMemo(() => {
    const map = new Map<string, SkillUser[]>();
    const add = (slug: string, user: SkillUser) => map.set(slug, [...(map.get(slug) ?? []), user]);
    for (const agent of agents.data?.items ?? []) {
      if (agent.status === "archived") continue;
      for (const slug of agent.skills ?? []) {
        add(slug, { kind: "agent", id: agent.id, name: agent.name, href: `/agents/${agent.id}` });
      }
    }
    for (const team of teams.data ?? []) {
      for (const slug of team.definition.skills ?? []) {
        add(slug, { kind: "team", id: team.id, name: team.name, href: `/agent-teams/${team.id}` });
      }
    }
    return map;
  }, [agents.data, teams.data]);

  const usersOf = useCallback((slug: string) => usage.get(slug) ?? [], [usage]);

  return {
    usage,
    usersOf,
    isLoading: agents.isLoading || teams.isLoading,
    /** False while loading, after a failed load or without every agent: "no users" cannot be claimed then. */
    isKnown: agents.isSuccess && teams.isSuccess && !partialAgents(agents.data),
    /** Set when not every agent was loaded. */
    partial: partialAgents(agents.data),
    isError: agents.isError || teams.isError,
    isRefetching: agents.isFetching || teams.isFetching,
    refetch: () => {
      if (agents.isError) void agents.refetch();
      if (teams.isError) void teams.refetch();
    },
  };
}

/** "2 agents, 1 team" — or "Not used". */
export function usageSummary(users: SkillUser[]): string {
  const agents = users.filter((user) => user.kind === "agent").length;
  const teams = users.filter((user) => user.kind === "team").length;
  const parts = [
    agents ? plural(agents, "agent") : null,
    teams ? plural(teams, "team") : null,
  ].filter(Boolean);
  return parts.length ? parts.join(", ") : "Not used";
}
