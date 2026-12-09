import { request } from "./http.ts";

export type A2aPublication = { enabled: boolean; cardUrl: string };

export function setAgentA2a(agentId: string, enabled: boolean): Promise<A2aPublication> {
  return request<A2aPublication>(`/api/v1/agents/${agentId}/a2a`, {
    method: "POST",
    body: JSON.stringify({ enabled }),
  });
}

export function setTeamA2a(teamId: string, enabled: boolean): Promise<A2aPublication> {
  return request<A2aPublication>(`/api/v1/agent-teams/${teamId}/a2a`, {
    method: "POST",
    body: JSON.stringify({ enabled }),
  });
}
