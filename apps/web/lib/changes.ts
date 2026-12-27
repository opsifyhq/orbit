/**
 * Change lifecycle (#86): version history, comparisons, restores and change proposals
 * for agents and skills, and the organization's review policy.
 */
import { useInfiniteQuery, useQuery } from "@tanstack/react-query";

import type { components } from "@orbit/api-client";

import type { AgentDefinitionBody } from "./agent-body";
import { api } from "./api";
import { ApiError } from "./http";
import { unwrap } from "./queries";
import type {
  ChangeDiff,
  ChangeProposal,
  ChangeProposalDetail,
  ChangeProposalPage,
  ChangeReviewSettings,
  SkillVersionSummary,
} from "./types";

export type ChangeResource = "agent" | "skill";

export const changeKeys = {
  review: ["change-review"] as const,
  /** Prefix of every proposal list. */
  lists: ["change-proposals"] as const,
  list: (params: Record<string, unknown>) => ["change-proposals", params] as const,
  /** Prefix of every proposal detail. */
  details: ["change-proposal"] as const,
  detail: (id: string) => ["change-proposal", id] as const,
  skillVersions: (id: string) => ["skills", id, "versions"] as const,
  compare: (resource: ChangeResource, id: string, from: number, to?: number) =>
    ["compare", resource, id, from, to ?? "current"] as const,
};

/** The API refused a direct save because the organization reviews changes. */
export function isReviewRequired(error: unknown): boolean {
  return error instanceof ApiError && error.status === 403 && error.code === "review_required";
}

export function useChangeReview() {
  return useQuery<ChangeReviewSettings>({
    queryKey: changeKeys.review,
    queryFn: async () => unwrap(await api.GET("/api/v1/settings/change-review")),
    staleTime: 30_000,
  });
}

export function useChangeProposals(params: {
  status?: string;
  resourceType?: ChangeResource;
  resourceId?: string;
  limit?: number;
}) {
  return useQuery<ChangeProposalPage>({
    queryKey: changeKeys.list(params),
    queryFn: async () =>
      unwrap(
        await api.GET("/api/v1/change-proposals", {
          params: { query: { ...params, limit: params.limit ?? 100 } },
        }),
      ),
  });
}

/** Every proposal that matches, a page at a time, newest first. */
export function useChangeProposalPages(params: { status?: string; resourceId?: string }) {
  return useInfiniteQuery({
    queryKey: [...changeKeys.lists, "pages", params] as const,
    initialPageParam: undefined as string | undefined,
    queryFn: async ({ pageParam }): Promise<ChangeProposalPage> =>
      unwrap(
        await api.GET("/api/v1/change-proposals", {
          params: { query: { ...params, limit: 50, cursor: pageParam } },
        }),
      ),
    getNextPageParam: (last) => last.nextCursor ?? undefined,
  });
}

export function useChangeProposal(id: string) {
  return useQuery<ChangeProposalDetail>({
    queryKey: changeKeys.detail(id),
    queryFn: async () =>
      unwrap(
        await api.GET("/api/v1/change-proposals/{proposal_id}", {
          params: { path: { proposal_id: id } },
        }),
      ),
  });
}

export function useSkillVersions(id: string) {
  return useQuery<SkillVersionSummary[]>({
    queryKey: changeKeys.skillVersions(id),
    queryFn: async () =>
      unwrap(
        await api.GET("/api/v1/skills/{skill_id}/versions", {
          params: { path: { skill_id: id } },
        }),
      ),
  });
}

export async function compareVersions(
  resource: ChangeResource,
  id: string,
  from: number,
  to?: number,
): Promise<ChangeDiff> {
  const query = { from, to };
  return resource === "agent"
    ? unwrap(
        await api.GET("/api/v1/agents/{agent_id}/versions/compare", {
          params: { path: { agent_id: id }, query },
        }),
      )
    : unwrap(
        await api.GET("/api/v1/skills/{skill_id}/versions/compare", {
          params: { path: { skill_id: id }, query },
        }),
      );
}

export async function restoreVersion(
  resource: ChangeResource,
  id: string,
  version: number,
  expectedVersion: number,
): Promise<void> {
  const body = { expectedVersion };
  if (resource === "agent") {
    unwrap(
      await api.POST("/api/v1/agents/{agent_id}/versions/{version}/restore", {
        params: { path: { agent_id: id, version } },
        body,
      }),
    );
  } else {
    unwrap(
      await api.POST("/api/v1/skills/{skill_id}/versions/{version}/restore", {
        params: { path: { skill_id: id, version } },
        body,
      }),
    );
  }
}

export async function proposeAgentChange(
  agentId: string,
  input: Omit<components["schemas"]["ProposeAgentChangeRequest"], "definition"> & { definition?: AgentDefinitionBody },
): Promise<ChangeProposal> {
  return unwrap(
    await api.POST("/api/v1/agents/{agent_id}/proposals", {
      params: { path: { agent_id: agentId } },
      // The schema has the definition as an object without fields.
      body: { ...input, definition: input.definition as never },
    }),
  );
}

export async function proposeSkillChange(
  skillId: string,
  input: components["schemas"]["ProposeSkillChangeRequest"],
): Promise<ChangeProposal> {
  return unwrap(
    await api.POST("/api/v1/skills/{skill_id}/proposals", {
      params: { path: { skill_id: skillId } },
      body: input,
    }),
  );
}

export type Decision = "approve" | "reject" | "withdraw";

export async function decideProposal(
  id: string,
  decision: Decision,
  note?: string,
): Promise<ChangeProposalDetail> {
  const init = { params: { path: { proposal_id: id } }, body: { note: note || undefined } };
  switch (decision) {
    case "approve":
      return unwrap(await api.POST("/api/v1/change-proposals/{proposal_id}/approve", init));
    case "reject":
      return unwrap(await api.POST("/api/v1/change-proposals/{proposal_id}/reject", init));
    case "withdraw":
      return unwrap(await api.POST("/api/v1/change-proposals/{proposal_id}/withdraw", init));
  }
}

export const STATUS_LABEL: Record<string, string> = {
  pending: "Pending review",
  approved: "Approved",
  rejected: "Rejected",
  withdrawn: "Withdrawn",
  superseded: "Superseded",
};

export const STATUS_VARIANT: Record<string, "warning" | "success" | "destructive" | "secondary"> = {
  pending: "warning",
  approved: "success",
  rejected: "destructive",
  withdrawn: "secondary",
  superseded: "secondary",
};

export const REVIEW_MODE_LABEL: Record<string, string> = {
  off: "Off",
  api_tokens: "Changes made with API tokens",
  all: "All changes",
};

export function resourceHref(proposal: Pick<ChangeProposal, "resourceType" | "resourceId">): string {
  return proposal.resourceType === "agent"
    ? `/agents/${proposal.resourceId}`
    : `/skills/${proposal.resourceId}`;
}
