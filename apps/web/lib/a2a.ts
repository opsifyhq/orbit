import { request } from "./http.ts";

export type A2aPublication = { enabled: boolean; cardUrl: string };

/**
 * Where the Agent Card of a published agent or team is served, relative to ORBIT's public
 * address (`ORBIT_PUBLIC_BASE_URL`, which only the API knows). The full URL comes back
 * only from publishing, so after a reload the page can show this path.
 */
export function agentCardPath(kind: "agent" | "team", id: string): string {
  return `/a2a/${kind === "agent" ? "agents" : "teams"}/${encodeURIComponent(id)}/.well-known/agent-card.json`;
}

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
