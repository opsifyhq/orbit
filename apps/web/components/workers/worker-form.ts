import { useState } from "react";

import type { WorkerFormValues } from "@/lib/worker-form";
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
  type ProfileField,
  type ProfileSection,
} from "@/lib/worker-profile-validation";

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
