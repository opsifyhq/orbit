"use client";

import { useQueries } from "@tanstack/react-query";

import { api } from "./api";
import { agentHasCodeHost, teamAgentIds, teamHasCodeHost } from "./code-host";
import { unwrap, useAgent, useConnections } from "./queries";
import { queryKeys } from "./query-keys";
import type { AgentDetail, AgentTeam } from "./types";

/**
 * Whether who does the work can reach GitHub or GitLab: the agent has such a connector,
 * or for a team one of its agents does (`lib/code-host` holds the rule). Undefined while
 * that is loading or could not be read. Pass no agent and no team to ask nothing.
 */
export function useCodeHost(who: { agentId?: string; team?: AgentTeam }): boolean | undefined {
  const agent = useAgent(who.agentId);
  const memberIds = who.team ? teamAgentIds(who.team.definition) : [];
  // The agents list does not say which connectors an agent has; the agent itself does.
  const members = useQueries({
    queries: memberIds.map((id) => ({
      queryKey: queryKeys.agent(id),
      queryFn: async (): Promise<AgentDetail> =>
        unwrap(await api.GET("/api/v1/agents/{agent_id}", { params: { path: { agent_id: id } } })),
      staleTime: 30_000,
    })),
  });
  const connections = useConnections();
  // A read that failed with nothing loaded leaves `data` undefined: "not known".
  if (who.agentId) return agentHasCodeHost(agent.data?.spec);
  if (!who.team) return undefined;
  return teamHasCodeHost({
    definition: who.team.definition,
    memberSpecs: members.map((member) => member.data?.spec),
    connections: connections.data,
  });
}
