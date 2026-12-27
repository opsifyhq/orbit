"use client";

import { useQuery, useQueryClient } from "@tanstack/react-query";

import { api } from "./api.ts";
import { request } from "./http.ts";
import { isPermanentClientError } from "./http.ts";
import { explainTestError, latencyLabel, plural, probeBody, renderConfig, type ProviderDraft, type TestResult } from "./provider-meta.ts";
import { queryKeys, unwrap } from "./queries.ts";
import type { ProviderView } from "./types.ts";
import { errorMessage } from "@orbit/api-client";
import type { NewItemAccess } from "./resource-save";

/** One provider. Shares the list's cache key prefix, so saving or testing refreshes it. */
export function useProvider(id: string) {
  return useQuery<ProviderView>({
    queryKey: [...queryKeys.providers, id],
    queryFn: async () =>
      unwrap(await api.GET("/api/v1/providers/{provider_id}", { params: { path: { provider_id: id } } })) as ProviderView,
    enabled: Boolean(id),
    retry: (count, error) => !isPermanentClientError(error) && count < 2,
  });
}

/** What uses a provider. Only for people who may manage it; others get no list. */
export function useProviderUsage(id: string, enabled = true) {
  return useQuery<{ usedBy: string[]; truncated: boolean }>({
    queryKey: [...queryKeys.providers, id, "usage"],
    queryFn: async () =>
      unwrap(await api.GET("/api/v1/providers/{provider_id}/usage", { params: { path: { provider_id: id } } })),
    enabled: enabled && Boolean(id),
    retry: false,
  });
}

/** "3 records use it" as a sentence part: the names, and "and more" when the list is cut off. */
export function usageSummary(usage: { usedBy: string[]; truncated: boolean }): string {
  const names = usage.usedBy.join(", ");
  return usage.truncated ? `${names} and more` : names;
}

export async function createProvider(draft: ProviderDraft, access?: NewItemAccess): Promise<ProviderView> {
  return unwrap(
    await api.POST("/api/v1/providers", {
      params: { query: access },
      body: {
        name: draft.name.trim(),
        kind: draft.kind,
        config: renderConfig(draft),
        enabled: draft.enabled,
        ...(draft.credential ? { credential: draft.credential } : {}),
      },
    }),
  ) as ProviderView;
}

/** `startedFrom`: the `updatedAt` the edit started from; a save based on an older one is refused. */
export async function updateProvider(
  provider: ProviderView,
  draft: ProviderDraft,
  startedFrom?: string | null,
): Promise<ProviderView> {
  return unwrap(
    await api.PATCH("/api/v1/providers/{provider_id}", {
      params: { path: { provider_id: provider.id } },
      body: {
        name: draft.name.trim(),
        config: renderConfig(draft, provider.config ?? {}),
        enabled: draft.enabled,
        ...(draft.credential ? { credential: draft.credential } : {}),
        expectedUpdatedAt: startedFrom ?? undefined,
      },
    }),
  ) as ProviderView;
}

export async function setProviderEnabled(id: string, enabled: boolean): Promise<void> {
  unwrap(await api.PATCH("/api/v1/providers/{provider_id}", { params: { path: { provider_id: id } }, body: { enabled } }));
}

export async function deleteProvider(id: string): Promise<void> {
  unwrap(await api.DELETE("/api/v1/providers/{provider_id}", { params: { path: { provider_id: id } } }));
}

// ---------------------------------------------------------------------------- tests

export interface TestOutcome extends TestResult {
  models: string[];
  /** One line for a toast. */
  summary: string;
}

/**
 * Test a saved provider with its stored credential. The API remembers the outcome on the
 * provider (`lastTest`), so the list and the provider page show it after a reload.
 * A test only reports: `importModels` also replaces the stored catalog with what the
 * endpoint lists.
 */
export function useTestProvider() {
  const client = useQueryClient();
  return async (id: string, options: { importModels?: boolean } = {}): Promise<TestOutcome> => {
    let outcome: TestOutcome;
    try {
      const result = unwrap(
        await api.POST("/api/v1/providers/{provider_id}/test", {
          params: { path: { provider_id: id }, query: { saveModels: Boolean(options.importModels) } },
        }),
      );
      outcome = {
        ok: result.ok,
        latencyMs: result.latencyMs,
        modelCount: result.models.length,
        models: result.models,
        error: result.error ?? undefined,
        at: Date.now(),
        summary: result.ok
          ? `Reachable in ${latencyLabel(result.latencyMs)}. ${plural(result.models.length, "model", "models")} found.`
          : `Test failed: ${explainTestError(result.error).message}`,
      };
    } catch (error) {
      outcome = { ok: false, error: errorMessage(error), models: [], at: Date.now(), summary: errorMessage(error) };
    }
    await client.invalidateQueries({ queryKey: queryKeys.providers });
    return outcome;
  };
}

/** Test an endpoint draft before it is saved. */
export async function testDraft(draft: ProviderDraft): Promise<TestOutcome> {
  try {
    // `request` adds auth and turns non-JSON error bodies into a readable message; a
    // probe that ran but failed comes back as `{ ok: false }`.
    const result = await request<{
      ok?: boolean;
      latencyMs?: number;
      models?: string[];
      error?: string | { message?: string };
      message?: string;
    }>("/api/v1/providers/probe", { method: "POST", body: JSON.stringify(probeBody(draft)) });
    const failure = typeof result.error === "string" ? result.error : (result.error?.message ?? result.message);
    const models = result.models ?? [];
    return result.ok
      ? {
          ok: true,
          latencyMs: result.latencyMs ?? 0,
          modelCount: models.length,
          models,
          at: Date.now(),
          summary: `Reachable in ${latencyLabel(result.latencyMs)}. ${plural(models.length, "model", "models")} found.`,
        }
      : {
          ok: false,
          error: failure ?? "The endpoint did not answer",
          models: [],
          at: Date.now(),
          summary: `Test failed: ${explainTestError(failure).message}`,
        };
  } catch (error) {
    return { ok: false, error: errorMessage(error), models: [], at: Date.now(), summary: errorMessage(error) };
  }
}
