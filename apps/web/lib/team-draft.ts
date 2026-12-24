/**
 * Team Studio's text fields that the API stores as numbers or lists, and where an API
 * error belongs in the form. Kept free of React so plain `node --test` tests can import it.
 */
import { parseWholeNumber } from "./number-field.ts";

/** Ranges from the API: `timeoutSeconds` in handlers/teams.rs, the rest in `validate_work_source`. */
export const TEAM_LIMITS = {
  timeoutSeconds: { min: 1, max: 86_400 },
  maxItems: { min: 1, max: 100 },
  maxAttempts: { min: 1, max: 10 },
  pollSeconds: { min: 5 },
} as const;

/** Ready labels as typed ("a, b"): split on commas, trimmed, without empties or repeats. */
export function parseLabels(text: string): string[] {
  return [...new Set(text.split(",").map((label) => label.trim()).filter(Boolean))];
}

/** The work source's numbers as typed, so a box can be emptied and retyped. */
export type SourceNumbers = { maxItems: string; maxAttempts: string; pollSeconds: string };

export function sourceNumbersFrom(
  source: { maxItems?: number | null; maxAttempts?: number | null; pollSeconds?: number | null } | null | undefined,
): SourceNumbers {
  return {
    maxItems: String(source?.maxItems ?? 5),
    maxAttempts: String(source?.maxAttempts ?? 1),
    pollSeconds: String(source?.pollSeconds ?? 60),
  };
}

export type TeamNumberField = "timeout" | keyof SourceNumbers;

/**
 * The numbers a save sends, and the error for each box the API would refuse. An empty
 * timeout means each agent's own limit. The API checks a work source's numbers only while
 * it is enabled, so a disabled one keeps what it has.
 */
export function parseTeamNumbers(
  timeout: string,
  numbers: SourceNumbers,
  sourceEnabled: boolean,
): {
  values: { timeoutSeconds: number | null; maxItems?: number; maxAttempts?: number; pollSeconds?: number };
  errors: Partial<Record<TeamNumberField, string>>;
} {
  const errors: Partial<Record<TeamNumberField, string>> = {};
  const values: ReturnType<typeof parseTeamNumbers>["values"] = { timeoutSeconds: null };
  if (timeout.trim()) {
    const parsed = parseWholeNumber(timeout, TEAM_LIMITS.timeoutSeconds.min, TEAM_LIMITS.timeoutSeconds.max);
    if (parsed.error === null) values.timeoutSeconds = parsed.value;
    else errors.timeout = parsed.error;
  }
  const limits: Record<keyof SourceNumbers, { min: number; max?: number }> = TEAM_LIMITS;
  for (const field of ["maxItems", "maxAttempts", "pollSeconds"] as const) {
    const parsed = parseWholeNumber(numbers[field], limits[field].min, limits[field].max);
    if (parsed.error === null) values[field] = parsed.value;
    else if (sourceEnabled) errors[field] = parsed.error;
  }
  return { values, errors };
}

export type TeamSection = "goal" | "agents" | "repository" | "triggers" | "skills" | "connections" | "worker";

/** The Team Studio section an API validation path belongs to; unknown paths open Goal. */
export function teamSectionOfPath(path: string): TeamSection {
  const head = path.split(/[.[]/)[0];
  if (["mode", "steps", "workflow", "model"].includes(head)) return "agents";
  if (["repository", "branch", "repositories", "workSource"].includes(head)) return "repository";
  if (head === "triggers") return "triggers";
  if (head === "skills") return "skills";
  if (["connectionIds", "nativeSubagentConnections", "envMappingIds"].includes(head)) return "connections";
  if (["timeoutSeconds", "autonomy", "harness", "workerProfileId", "autoLaunch"].includes(head)) return "worker";
  return "goal";
}
