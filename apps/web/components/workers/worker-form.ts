import { useState } from "react";

import type { WorkerProfile } from "@/lib/types";
import {
  agentScopeIssue,
  authSecretIssue,
  driverIssue,
  envMappingIssues,
  FIELD_SECTION,
  imageIssue,
  resourceIssues,
  tagIssue,
  toolRuleIssues,
  toolRulesBody,
  toolRulesFrom,
  type ProfileField,
  type ProfileSection,
  type ToolRule,
} from "@/lib/worker-profile-validation";

export type InlineMapping = {
  envVar: string;
  /** A variable has one source: a connection's credential or a stored secret. */
  source: "connection" | "secret";
  connectionId: string;
  secretKey: string;
  /** Carried through untouched so a save never drops a field the form does not show. */
  secretRef?: string | null;
};

export type WorkerFormValues = {
  name: string;
  harness: string;
  target: string;
  driver: string;
  image: string;
  tag: string;
  authSecret: string;
  envMappings: InlineMapping[];
  envMappingIds: string[];
  agentScope: "all" | "selected";
  agentIds: string[];
  cpuRequest: string;
  memoryRequest: string;
  cpuLimit: string;
  memoryLimit: string;
  workspaceSize: string;
  replicas: string;
  allowWebSearch: boolean;
  allowWebFetch: boolean;
  allowGlab: boolean;
  allowGh: boolean;
  toolRules: ToolRule[];
  /** Catalog tool slugs the launcher adds to the worker (ADR 0018). */
  tools: string[];
};

export type FieldErrors = Partial<Record<ProfileField, string>>;

export type WorkerFormApi = {
  values: WorkerFormValues;
  /** Merge a patch into the form. Clears what the server last said about it. */
  set: (patch: Partial<WorkerFormValues>) => void;
  /** Field errors to show now: format problems at once, missing values after a save attempt, and the server's. */
  errors: FieldErrors;
  /** Per-row problems in the inline environment mappings, shown under the same rules. */
  envRowErrors: Array<{ envVar?: string; source?: string }>;
  /** Per-row problems in the custom tool rules. */
  toolRowErrors: Array<string | undefined>;
};

type Resources = {
  requests?: { cpu?: string; memory?: string };
  limits?: { cpu?: string; memory?: string };
  workspace?: { sizeLimit?: string };
};

/**
 * Harness-neutral starting point. Image and tag stay empty so the API applies the
 * installation's registry and version. The model is chosen on the agent/team, not on the
 * worker profile.
 */
export const DEFAULT_WORKER_FORM: WorkerFormValues = {
  // Named after the harness once one is chosen (see `workerSetupName`).
  name: "",
  harness: "",
  target: "docker",
  driver: "process",
  image: "",
  tag: "",
  authSecret: "",
  envMappings: [],
  envMappingIds: [],
  agentScope: "all",
  agentIds: [],
  cpuRequest: "100m",
  memoryRequest: "256Mi",
  cpuLimit: "1",
  memoryLimit: "1Gi",
  workspaceSize: "1Gi",
  replicas: "1",
  allowWebSearch: false,
  allowWebFetch: false,
  allowGlab: false,
  allowGh: false,
  toolRules: [],
  tools: [],
};

/** Form values for an existing profile. */
export function valuesFromProfile(profile: WorkerProfile): WorkerFormValues {
  // Older installs stored `{}` here instead of a list; treat anything but a list as empty.
  const rawMappings: unknown = (profile as { envMappings?: unknown }).envMappings;
  const mappings = Array.isArray(rawMappings)
    ? (rawMappings as Array<{
        envVar?: string;
        connectionId?: string | null;
        secretKey?: string | null;
        secretRef?: string | null;
      }>)
    : [];
  const scoped = (profile as WorkerProfile & { agentScope?: string }).agentScope === "selected";
  const resources = ((profile as WorkerProfile & { resources?: Record<string, unknown> }).resources ??
    {}) as Resources;
  return {
    name: profile.name,
    harness: profile.harnessKind,
    target: profile.target,
    driver: profile.executionDriver,
    image: profile.image,
    tag: profile.imageTag,
    authSecret: profile.authSecretName ?? "",
    envMappings: mappings.map((m) => ({
      envVar: m.envVar ?? "",
      // The worker reads the connection first, so a row with one is a connection row.
      source: m.connectionId ? "connection" : "secret",
      connectionId: m.connectionId ?? "",
      secretKey: m.secretKey ?? "",
      ...(m.secretRef ? { secretRef: m.secretRef } : {}),
    })),
    envMappingIds: [],
    agentScope: scoped ? "selected" : "all",
    agentIds: profile.agentIds,
    cpuRequest: resources.requests?.cpu ?? "100m",
    memoryRequest: resources.requests?.memory ?? "256Mi",
    cpuLimit: resources.limits?.cpu ?? "1",
    memoryLimit: resources.limits?.memory ?? "1Gi",
    workspaceSize: resources.workspace?.sizeLimit ?? "1Gi",
    replicas: String(profile.replicas ?? 1),
    allowWebSearch: profile.allowWebSearch,
    allowWebFetch: profile.allowWebFetch,
    allowGlab: profile.allowGlab,
    allowGh: profile.allowGh,
    toolRules: toolRulesFrom(profile.nativeToolPermissions),
    tools: profile.tools ?? [],
  };
}

export type EditorIssue = {
  section: ProfileSection;
  message: string;
  field?: ProfileField;
  /** Shown while typing (a format problem), not only after a save attempt (a missing value). */
  live: boolean;
};

const SECTION_ORDER: ProfileSection[] = ["runtime", "scope", "permissions", "environment", "resources"];

/** Problems that stop a save, in section order. Everything else is left to the API. */
export function validateWorkerForm(values: WorkerFormValues): EditorIssue[] {
  const issues: EditorIssue[] = [];
  const add = (field: ProfileField, message: string, live: boolean) =>
    issues.push({ section: FIELD_SECTION[field], field, message, live });

  if (!values.name.trim()) add("name", "Give the setup a name.", false);
  if (!values.harness) add("harness", "Choose a harness.", false);
  const driver = driverIssue(values.target, values.driver);
  if (driver) add("driver", driver, true);
  const image = imageIssue(values.image);
  if (image) add("image", image, true);
  const tag = tagIssue(values.tag);
  if (tag) add("tag", tag, true);

  const secret = authSecretIssue(values.authSecret);
  if (secret) add("authSecret", secret, true);

  const scope = agentScopeIssue(values.agentScope, values.agentIds);
  if (scope) add("agents", scope, false);

  // Tool rules are only edited (and shown) for OpenCode; elsewhere they are kept as stored.
  const toolIssues = values.harness === "opencode" ? toolRuleIssues(values.toolRules) : [];
  const toolRows = toolIssues.filter(Boolean).length;
  if (toolRows) {
    // A row just added has no name yet: that is a missing value, not a mistake to flag at once.
    const typed = toolIssues.some((issue, index) => issue && values.toolRules[index].tool.trim());
    add("nativeTools", `${toolRows} tool ${toolRows === 1 ? "rule needs" : "rules need"} fixing.`, typed);
  }

  const env = envMappingIssues(values.envMappings);
  if (env.count) {
    add("envMappings", `${env.count} ${env.count === 1 ? "variable needs" : "variables need"} fixing.`, false);
  }

  for (const issue of resourceIssues(values)) add(issue.field, issue.message, true);
  const replicas = Number(values.replicas);
  if (!Number.isInteger(replicas) || replicas < 1 || replicas > 20) {
    add("replicas", "Replicas must be a whole number between 1 and 20.", true);
  } else if (replicas > 1 && values.target !== "kubernetes") {
    add("replicas", "Replicas above 1 requires the Kubernetes target.", true);
  }

  return issues.sort((a, b) => SECTION_ORDER.indexOf(a.section) - SECTION_ORDER.indexOf(b.section));
}

/** Form state, its client-side issues and the errors to show, server errors included. */
export function useWorkerForm(initial: () => WorkerFormValues, attempted: boolean) {
  const [values, setValues] = useState<WorkerFormValues>(initial);
  const [serverErrors, setServerErrors] = useState<FieldErrors>({});
  const issues = validateWorkerForm(values);

  const errors: FieldErrors = {};
  for (const issue of issues) {
    if (issue.field && (issue.live || attempted) && !errors[issue.field]) errors[issue.field] = issue.message;
  }
  for (const [field, message] of Object.entries(serverErrors) as Array<[ProfileField, string]>) {
    errors[field] ??= message;
  }

  const env = envMappingIssues(values.envMappings);
  // A missing name or source shows after a save attempt; a malformed name as soon as it is typed.
  const envRowErrors = env.rows.map((row, index) => {
    const typed = Boolean(values.envMappings[index]?.envVar.trim());
    return {
      envVar: row.envVar && (attempted || typed) ? row.envVar : undefined,
      source: attempted ? row.source : undefined,
    };
  });

  const form: WorkerFormApi = {
    values,
    set: (patch) => {
      setValues((current) => ({ ...current, ...patch }));
      setServerErrors({});
    },
    errors,
    envRowErrors,
    // An unnamed row says so after a save attempt; a bad name as soon as it is typed.
    toolRowErrors: toolRuleIssues(values.toolRules).map((issue, index) =>
      issue && (attempted || values.toolRules[index].tool.trim()) ? issue : undefined,
    ),
  };
  return { form, issues, setServerErrors };
}

function resourcesFrom(values: WorkerFormValues) {
  return {
    requests: { cpu: values.cpuRequest || undefined, memory: values.memoryRequest || undefined },
    limits: { cpu: values.cpuLimit || undefined, memory: values.memoryLimit || undefined },
    workspace: { sizeLimit: values.workspaceSize || undefined },
  };
}

/** The request body for creating or updating a profile. Every field the form owns is sent. */
export function buildProfileBody(values: WorkerFormValues, editing: WorkerProfile | null) {
  return {
    name: values.name.trim(),
    harnessKind: values.harness,
    target: values.target,
    executionDriver: values.driver,
    image: values.image.trim(),
    imageTag: values.tag.trim(),
    agentScope: values.agentScope,
    agentIds: values.agentScope === "selected" ? values.agentIds : [],
    authSecretName: values.authSecret.trim() || undefined,
    // Stored values are never sent back by the API. `null` keeps each one as it is; this
    // form does not edit them (they are set through the API or an import).
    env: Object.fromEntries(Object.keys(editing?.env ?? {}).map((name) => [name, null])),
    // One source per variable, so a stale secret key never rides along with a connection.
    envMappings: values.envMappings.map((m) =>
      m.source === "connection"
        ? { envVar: m.envVar.trim(), connectionId: m.connectionId || null, secretKey: null }
        : {
            envVar: m.envVar.trim(),
            connectionId: null,
            secretKey: m.secretKey.trim() || null,
            ...(m.secretRef ? { secretRef: m.secretRef } : {}),
          },
    ),
    envMappingIds: values.envMappingIds,
    allowWebSearch: values.allowWebSearch,
    allowWebFetch: values.allowWebFetch,
    allowGlab: values.allowGlab,
    allowGh: values.allowGh,
    nativeToolPermissions: toolRulesBody(values.toolRules),
    tools: values.tools,
    resources: resourcesFrom(values),
    replicas: Number(values.replicas),
  };
}

/** True when a saved change needs the running worker restarted to take effect. */
export function restartFieldsChanged(editing: WorkerProfile | null, values: WorkerFormValues): boolean {
  if (!editing) return false;
  const existingResources = ((editing as WorkerProfile & { resources?: Record<string, unknown> }).resources ??
    {}) as Resources;
  return (
    editing.image !== values.image ||
    editing.imageTag !== values.tag ||
    editing.target !== values.target ||
    editing.executionDriver !== values.driver ||
    editing.harnessKind !== values.harness ||
    (editing.authSecretName ?? "") !== values.authSecret ||
    (editing.tools ?? []).join(",") !== values.tools.join(",") ||
    (editing.replicas ?? 1) !== Number(values.replicas) ||
    JSON.stringify(existingResources) !== JSON.stringify(resourcesFrom(values))
  );
}
