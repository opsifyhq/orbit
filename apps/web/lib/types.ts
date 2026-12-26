import type { components } from "@orbit/api-client";

export type AgentSummary = components["schemas"]["AgentSummary"];
export type AgentDetail = components["schemas"]["AgentDetail"];
export type AgentVersionView = components["schemas"]["AgentVersionView"];
export type ExecutionRecord = components["schemas"]["ExecutionRecord"];
/** One run as its own page reads it: with whether this person may act on it. */
export type ExecutionView = components["schemas"]["ExecutionView"];
export type ExecutionEventRecord = components["schemas"]["ExecutionEventRecord"];
export type HarnessView = components["schemas"]["HarnessView"];
export type ProviderView = components["schemas"]["ProviderView"];
export type ToolPolicyView = components["schemas"]["ToolPolicyView"];
export type ConnectorView = components["schemas"]["ConnectorView"];
export type ConnectionView = components["schemas"]["ConnectionView"];
export type DashboardResponse = components["schemas"]["DashboardResponse"];
export type MeResponse = components["schemas"]["MeResponse"];
export type MetaResponse = components["schemas"]["MetaResponse"];
export type AgentPage = components["schemas"]["AgentPage"];
export type ExecutionPage = components["schemas"]["ExecutionPage"];
export type ApiTokenView = components["schemas"]["ApiTokenView"];
export type CreatedApiToken = components["schemas"]["CreatedApiToken"];
export type Organization = components["schemas"]["Organization"];
export type User = components["schemas"]["User"];
export type AgentDefinition = components["schemas"]["AgentDefinition"];
export type AgentSpec = components["schemas"]["AgentSpec"];
export type ProviderProbeResponse = components["schemas"]["ProviderProbeResponse"];
export type Trigger = components["schemas"]["TriggerView"];
export type ApprovalWithExecution = components["schemas"]["ApprovalView"];
export type WorkerView = components["schemas"]["WorkerView"];
export type Skill = components["schemas"]["Skill"];
export type SkillView = components["schemas"]["SkillView"];
export type WorkerProfile = components["schemas"]["WorkerProfileView"];
export type WorkerBootstrap = components["schemas"]["WorkerBootstrap"];
// Generated from the API schema so the UI cannot drift from the server contract.
export type WorkSource = components["schemas"]["WorkSourceDefinition"] & {
  provider: "github" | "gitlab";
};
export type TeamRepository = components["schemas"]["RepositorySpec"];

// The API schema types these JSON columns as `unknown`; the UI reads known keys from
// them, so narrow just those fields while every other field comes from the generated schema.
export type AgentTeam = Omit<components["schemas"]["AgentTeamView"], "definition"> & {
  definition: {
    mode?: "pipeline" | "native" | "workflow";
    workflow?: Workflow | null;
    instructions?: string;
    repository?: string | null;
    branch?: string | null;
    workSource?: WorkSource | null;
    repositories?: TeamRepository[];
    model?: { provider?: string | null; model?: string | null; management?: string | null } | null;
    workerProfileId?: string | null;
    autoLaunch?: boolean;
    skills?: string[];
    harness?: string | null;
    connectionIds?: string[];
    nativeSubagentConnections?: boolean;
    envMappingIds?: string[];
    triggers?: Array<{ type: "schedule"; cron: string; timezone?: string; task?: string }>;
    timeoutSeconds?: number | null;
    autonomy?: {
      mode?: "follow_primary" | "fixed";
      level?: number | null;
      approvalMode?: "auto" | "always" | "writes" | null;
    } | null;
    steps?: Array<{ agentId: string; model?: { provider?: string | null; model?: string | null; management?: string | null } | null }>;
  };
};

import type { Workflow } from "./workflow";

export type TeamRun = Omit<components["schemas"]["TeamRun"], "input"> & {
  input: Record<string, unknown>;
};

export type TeamStep = Omit<components["schemas"]["TeamStep"], "input"> & {
  input: Record<string, unknown>;
};

export type TeamRunDetail = { run: TeamRun; steps: TeamStep[] };

export type WorkerLaunch = components["schemas"]["WorkerLaunch"];
export type AuditLogRecord = components["schemas"]["AuditLogRecord"];
export type AuditLogPage = components["schemas"]["AuditLogPage"];
export type ChangeProposal = components["schemas"]["ChangeProposal"];
export type ChangeProposalPage = components["schemas"]["ChangeProposalPage"];
export type ChangeProposalDetail = components["schemas"]["ChangeProposalDetail"];
export type ChangeDiff = components["schemas"]["ChangeDiff"];
export type DiffFile = components["schemas"]["DiffFile"];
export type DiffLine = components["schemas"]["DiffLine"];
export type ChangeReviewSettings = components["schemas"]["ChangeReviewSettings"];
export type SkillVersionSummary = components["schemas"]["SkillVersionSummary"];
