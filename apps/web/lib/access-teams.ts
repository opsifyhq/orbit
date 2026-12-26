"use client";

import type { components } from "@orbit/api-client";

import { request, requestAll } from "./http";

type Schemas = components["schemas"];

export type AccessTeam = Schemas["AccessTeam"];
export type TeamMemberRecord = Schemas["TeamMember"];
export type TeamAccessSummary = Schemas["TeamAccessSummary"];
export type TeamResourceItem = Schemas["TeamResourceItem"];
export type TeamResourcesPage = Schemas["TeamResourcesPage"];

export function listAccessTeams(): Promise<AccessTeam[]> {
  return requestAll<AccessTeam>("/api/v1/teams");
}

export function createAccessTeam(body: { name: string; slug: string }): Promise<AccessTeam> {
  return request<AccessTeam>("/api/v1/teams", { method: "POST", body: JSON.stringify(body) });
}

export function deleteAccessTeam(id: string): Promise<void> {
  return request<void>(`/api/v1/teams/${id}`, { method: "DELETE" });
}

export function listTeamMembers(teamId: string): Promise<TeamMemberRecord[]> {
  return request<{ items: TeamMemberRecord[] }>(`/api/v1/teams/${teamId}/members?limit=500`).then(
    (page) => page.items,
  );
}

export function addTeamMember(
  teamId: string,
  body: { userId: string; role: string },
): Promise<TeamMemberRecord> {
  return request<TeamMemberRecord>(`/api/v1/teams/${teamId}/members`, {
    method: "POST",
    body: JSON.stringify(body),
  });
}

export function removeTeamMember(teamId: string, userId: string): Promise<void> {
  return request<void>(`/api/v1/teams/${teamId}/members/${userId}`, { method: "DELETE" });
}

export interface TeamResourceQuery {
  type?: string;
  cursor?: string;
  limit?: number;
}

/** Server-filtered team access overview. Never assemble this from resource list endpoints. */
export function listTeamResources(
  teamId: string,
  query: TeamResourceQuery = {},
): Promise<TeamResourcesPage> {
  const params = new URLSearchParams();
  if (query.type) params.set("type", query.type);
  if (query.cursor) params.set("cursor", query.cursor);
  if (query.limit) params.set("limit", String(query.limit));
  const suffix = params.toString();
  return request<TeamResourcesPage>(
    `/api/v1/teams/${teamId}/resources${suffix ? `?${suffix}` : ""}`,
  );
}
