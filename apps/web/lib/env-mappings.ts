"use client";

import { useMemo } from "react";

import { request, requestAll } from "./http";
import { type NewItemAccess, withNewItemAccess } from "./resource-save";
import { useEnvMappings, useWorkerProfiles } from "./queries";

export interface EnvMappingEntry {
  envVar: string;
  connectionId?: string | null;
  secretKey?: string | null;
  secretRef?: string | null;
  /** Write-only literal value; responses replace it with hasValue. */
  value?: string | null;
  hasValue?: boolean;
}

export interface EnvMappingRecord {
  id: string;
  name: string;
  description: string;
  mappings: EnvMappingEntry[];
  ownerTeamId?: string | null;
  visibility?: string | null;
  /** Whether the caller may change or share it. */
  canManage?: boolean;
  createdAt: string;
  updatedAt: string;
}

export function listEnvMappings(): Promise<EnvMappingRecord[]> {
  return requestAll<EnvMappingRecord>("/api/v1/env-mappings");
}

export function workerProfileEnvMappings(profileId: string): Promise<EnvMappingRecord[]> {
  return request<{ items: EnvMappingRecord[] }>(
    `/api/v1/worker-profiles/${profileId}/env-mappings?limit=500`,
  ).then((page) => page.items);
}

export function createEnvMapping(
  body: { name: string; description: string; mappings: EnvMappingEntry[] },
  access?: NewItemAccess,
): Promise<EnvMappingRecord> {
  return request<EnvMappingRecord>(withNewItemAccess("/api/v1/env-mappings", access), {
    method: "POST",
    body: JSON.stringify(body),
  });
}

export function deleteEnvMapping(id: string): Promise<void> {
  return request<void>(`/api/v1/env-mappings/${id}`, { method: "DELETE" });
}

export function updateEnvMapping(
  id: string,
  body: { name: string; description: string; mappings: EnvMappingEntry[]; expectedUpdatedAt?: string },
): Promise<EnvMappingRecord> {
  return request<EnvMappingRecord>(`/api/v1/env-mappings/${id}`, {
    method: "PATCH",
    body: JSON.stringify(body),
  });
}

// ---------------------------------------------------------------------------- hooks

/** One environment, found in the list (the API has no single GET). */
export function useEnvMapping(id: string) {
  const mappings = useEnvMappings();
  return { ...mappings, data: mappings.data?.find((mapping) => mapping.id === id) };
}

/** Which worker setups use each variable set. `known` is false until the setups are read. */
export function useEnvMappingUsage() {
  const profiles = useWorkerProfiles();
  const usedBy = useMemo(() => {
    const result = new Map<string, Array<{ id: string; name: string }>>();
    for (const profile of profiles.data ?? []) {
      for (const id of profile.envMappingIds ?? []) {
        result.set(id, [...(result.get(id) ?? []), { id: profile.id, name: profile.name }]);
      }
    }
    return result;
  }, [profiles.data]);
  const allProfiles = useMemo(
    () => (profiles.data ?? []).map((profile) => ({ id: profile.id, name: profile.name })),
    [profiles.data],
  );
  return { usedBy, known: profiles.isSuccess, profiles: allProfiles };
}
