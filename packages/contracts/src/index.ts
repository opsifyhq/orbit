import { z } from "zod";

/**
 * Shared agent-definition validation for the web app (and a future mobile app).
 * Only schemas with a consumer are exported; building blocks stay private.
 * Keep these aligned with `crates/orbit-domain` (camelCase JSON, orbit.io/v1).
 */

const harnessKindSchema = z.enum(["mock", "opencode", "claude_code", "pi", "generic"]);

const executionModeSchema = z.enum(["on_demand", "long_running"]);
const placementTargetSchema = z.enum(["auto", "local", "docker", "kubernetes"]);
const modelManagementSchema = z.enum(["harness", "platform"]);

/** Caps `AgentSpec::validate` (orbit-domain) enforces; checked on save, not on read. */
export const MAX_AGENT_CONSTRAINTS = 50;
export const MAX_AGENT_TRIGGERS = 20;
const EVENT_SUBJECT = /^[A-Za-z0-9._>*-]{1,200}$/;

const CONNECTOR_ALIAS = /^[a-z][a-z0-9_]{0,23}$/;

/** The shape the API takes for a new schedule: five fields, or a nickname its parser knows. */
export function hasCronShape(cron: string): boolean {
  const value = cron.trim();
  return value.split(/\s+/).length === 5 || /^@(yearly|annually|monthly|weekly|daily|midnight|hourly)$/i.test(value);
}

const connectorBindingSchema = z.object({
  connector: z
    .string()
    .min(1, "connector is required")
    .regex(/^[a-z0-9][a-z0-9_-]{0,62}$/, "invalid connector slug"),
  connectionId: z.string().uuid().nullish(),
  alias: z.string().trim().nullish(),
  capabilities: z.array(z.string()).default([]),
});

const triggerSchema = z.discriminatedUnion("type", [
  z.object({
    type: z.literal("schedule"),
    cron: z.string().trim().min(1, "cron expression is required"),
    timezone: z.string().optional(),
    /** What the agent is asked to do each time the schedule fires. */
    task: z.string().max(20000).optional(),
  }),
  // Wire name is snake_case (`secret_ref`): `TriggerSpec` only renames its variants.
  z.object({ type: z.literal("webhook"), secret_ref: z.string().nullish() }),
  z.object({ type: z.literal("event"), subject: z.string().min(1, "event subject is required") }),
  z.object({ type: z.literal("manual") }),
]);

const autonomySchema = z.object({
  level: z.number().int().min(1).max(4),
  approvalMode: z.enum(["auto", "always", "writes"]).default("auto"),
  maxExecutionsPerHour: z.number().int().min(1).max(10000).optional(),
});

const networkPolicySchema = z.object({
  mode: z.enum(["default", "allowlist", "denied"]).nullish(),
  allowedHosts: z.array(z.string()).default([]),
});

const resourceLimitsSchema = z.object({
  timeoutSeconds: z.number().int().min(1).max(86400),
  maxConcurrentExecutions: z.number().int().min(1).max(20),
  memoryMb: z.number().int().min(64).max(65536).optional(),
  cpuMillis: z.number().int().min(100).max(64000).optional(),
  maxOutputTokens: z.number().int().min(1).max(1_000_000).optional(),
  network: networkPolicySchema.nullish(),
});

export function hasUnsupportedNetwork(network: z.infer<typeof networkPolicySchema> | null | undefined) {
  return network?.mode === "denied" || network?.mode === "allowlist" || Boolean(network?.allowedHosts.length);
}

export const agentSpecSchema = z.object({
  harness: z
    .object({
      type: harnessKindSchema,
      executionMode: executionModeSchema.default("on_demand"),
      placement: placementTargetSchema.default("auto"),
      // A harness without a config is stored and returned with `config: null` (so its
      // checksum stays as it was); read it as `{}`.
      config: z
        .record(z.string(), z.unknown())
        .nullish()
        .transform((config) => config ?? {}),
    })
    .optional(),
  model: z
    .object({
      management: modelManagementSchema.default("harness"),
      provider: z.string().optional(),
      model: z.string().optional(),
      params: z.record(z.string(), z.unknown()).default({}),
    })
    .default({ management: "harness", params: {} }),
  /**
   * Harness-specific options keyed by harness kind (`opencode`, `pi`, ...). Not edited by
   * the Agent Studio form, but it must round-trip: Zod strips unknown keys, so omitting it
   * here silently drops it on every UI save (#109).
   */
  harnessConfig: z.record(z.string(), z.unknown()).default({}),
  instructions: z.object({
    system: z.string().min(1, "system instructions are required").max(200_000),
    constraints: z.array(z.string()).default([]),
  }),
  connectors: z.array(connectorBindingSchema).default([]),
  skills: z.array(z.string()).default([]),
  /** Command-line tools a worker must have to run this agent (ADR 0018). */
  requiredTools: z.array(z.string()).max(16).default([]),
  triggers: z.array(triggerSchema).default([]),
  autonomy: autonomySchema.default({ level: 2, approvalMode: "auto" }),
  resources: resourceLimitsSchema.default({
    timeoutSeconds: 300,
    maxConcurrentExecutions: 1,
  }),
  memory: z
    .object({
      enabled: z.boolean().default(false),
      strategy: z.enum(["none", "short_term", "summary"]).default("none"),
      retentionDays: z.number().int().min(1).max(3650).optional(),
      maxEntries: z.number().int().min(1).max(50).optional(),
      maxContextBytes: z.number().int().min(512).max(65536).optional(),
    })
    .default({ enabled: false, strategy: "none" }),
  /** Pre-filled task for manual runs (mirrors `RunDefaults` in orbit-domain). */
  runDefaults: z.object({ task: z.string().optional() }).optional(),
});

export const agentDefinitionSchema = z.object({
  apiVersion: z.literal("orbit.io/v1"),
  kind: z.literal("Agent"),
  metadata: z.object({
    name: z.string().trim().min(1, "name is required").max(120),
    description: z.string().max(2000).default(""),
    labels: z.record(z.string(), z.string()).default({}),
  }),
  // Keep the read schema permissive so Studio can repair older definitions.
  spec: agentSpecSchema.refine((spec) => spec.resources.maxOutputTokens == null, {
    path: ["resources", "maxOutputTokens"],
    message: "Remove the unsupported output token cap under Run limits before saving.",
  }).refine((spec) => !hasUnsupportedNetwork(spec.resources.network), {
    path: ["resources", "network"],
    message: "Enforce isolation on the worker network before removing unsupported egress restrictions.",
  }).superRefine((spec, ctx) => {
    if (spec.instructions.constraints.length > MAX_AGENT_CONSTRAINTS) {
      ctx.addIssue({
        code: "custom",
        path: ["instructions", "constraints"],
        message: `at most ${MAX_AGENT_CONSTRAINTS} constraints`,
      });
    }
    // The API's limit for the task of a run (bytes, not letters), which this one pre-fills.
    if (new TextEncoder().encode(spec.runDefaults?.task?.trim()).length > 96 * 1024) {
      ctx.addIssue({
        code: "custom",
        path: ["runDefaults", "task"],
        message: "the default task must be at most 96 KiB (98304 bytes)",
      });
    }
    if (spec.triggers.length > MAX_AGENT_TRIGGERS) {
      ctx.addIssue({ code: "custom", path: ["triggers"], message: `at most ${MAX_AGENT_TRIGGERS} triggers per agent` });
    }
    spec.connectors.forEach((binding, index) => {
      if (binding.alias != null && !CONNECTOR_ALIAS.test(binding.alias)) {
        ctx.addIssue({
          code: "custom",
          path: ["connectors", index, "alias"],
          message: "alias must start with a lowercase letter and use lowercase letters, digits or underscores",
        });
      }
    });
    spec.triggers.forEach((trigger, index) => {
      if (trigger.type === "schedule" && trigger.cron && !hasCronShape(trigger.cron)) {
        ctx.addIssue({
          code: "custom",
          path: ["triggers", index, "cron"],
          message: "use a 5-field cron expression or a nickname such as @daily",
        });
      }
      if (trigger.type === "event" && trigger.subject && !EVENT_SUBJECT.test(trigger.subject)) {
        ctx.addIssue({
          code: "custom",
          path: ["triggers", index, "subject"],
          message: "use at most 200 letters, digits and . _ - > * in the event subject",
        });
      }
    });
  }),
});
export type AgentDefinition = z.infer<typeof agentDefinitionSchema>;

export const AUTONOMY_LEVELS = [
  { level: 1, name: "Observe", description: "Read-only access to connected services." },
  { level: 2, name: "Recommend", description: "Analyse and propose actions; writes are blocked." },
  { level: 3, name: "Prepare", description: "Prepare writes and side effects; humans approve." },
  { level: 4, name: "Autonomous", description: "Execute allowlisted actions within policy." },
] as const;

export function emptyAgentDefinition(): AgentDefinition {
  return {
    apiVersion: "orbit.io/v1",
    kind: "Agent",
    metadata: { name: "", description: "", labels: {} },
    spec: {
      model: { management: "harness", params: {} },
      harnessConfig: {},
      instructions: { system: "", constraints: [] },
      connectors: [],
      skills: [],
      requiredTools: [],
      triggers: [],
      autonomy: { level: 2, approvalMode: "auto" },
      resources: { timeoutSeconds: 300, maxConcurrentExecutions: 1 },
      memory: { enabled: false, strategy: "none" },
    },
  };
}
