import type { EnvMappingEntry, EnvMappingRecord } from "./env-mappings.ts";

/**
 * Pure helpers for environments (env mappings): the editable rows, their validation and
 * the status of a stored environment. No runtime imports, so `node --test` can load it.
 */

export type Source = "connection" | "secret" | "value";

export interface VariableRow {
  envVar: string;
  source: Source;
  connectionId: string;
  secretKey: string;
  /** Carried through untouched so editing never drops a field the form does not show. */
  secretRef?: string | null;
  /** A literal value, write-only; hasValue means one is already stored. */
  value: string;
  hasValue: boolean;
  /** The name a stored value was read under; the API keeps the value only for that name. */
  storedName?: string;
  /** True once the name was typed by hand, so suggestions stop overwriting it. */
  named: boolean;
}

export const emptyRow = (): VariableRow => ({
  envVar: "",
  source: "connection",
  connectionId: "",
  secretKey: "",
  value: "",
  hasValue: false,
  named: false,
});

/** A name a shell and a process environment will both accept. */
export const ENV_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** "github" → "GITHUB_TOKEN": a sensible starting name for a connection's credential. */
export function suggestName(connectorSlug: string): string {
  return `${connectorSlug.replace(/[^A-Za-z0-9]+/g, "_").toUpperCase()}_TOKEN`;
}

/** The rows of a stored set. A copy holds no stored values: the API does not copy them. */
export function toRows(mapping: Pick<EnvMappingRecord, "mappings">, copy = false): VariableRow[] {
  return mapping.mappings.map((entry) => ({
    envVar: entry.envVar,
    source: entry.connectionId ? "connection" : entry.secretKey || entry.secretRef ? "secret" : "value",
    connectionId: entry.connectionId ?? "",
    secretKey: entry.secretKey ?? "",
    secretRef: entry.secretRef,
    value: "",
    hasValue: Boolean(entry.hasValue) && !copy,
    ...(entry.hasValue ? { storedName: entry.envVar } : {}),
    named: true,
  }));
}

/** Whether saving without a typed value keeps the stored one. */
export function keepsValue(row: VariableRow): boolean {
  return row.hasValue && row.envVar.trim() === row.storedName;
}

/** A row that says where a value comes from but not for which variable; it would be dropped. */
export function lacksName(row: VariableRow): boolean {
  return (
    !row.envVar.trim() &&
    Boolean(row.connectionId || row.secretKey.trim() || row.secretRef || row.value.trim() || row.hasValue)
  );
}

/**
 * The entries a set of rows saves. Empty rows are dropped. A variable has one source:
 * whatever the other source held is not sent, so a stale secret never rides along.
 */
export function toEntries(rows: VariableRow[]): EnvMappingEntry[] {
  return rows
    .filter((row) => row.envVar.trim())
    .map((row) =>
      row.source === "connection"
        ? { envVar: row.envVar.trim(), connectionId: row.connectionId || null, secretKey: null }
        : row.source === "secret"
          ? {
              envVar: row.envVar.trim(),
              connectionId: null,
              secretKey: row.secretKey.trim() || null,
              ...(row.secretRef ? { secretRef: row.secretRef } : {}),
            }
          : {
              envVar: row.envVar.trim(),
              connectionId: null,
              secretKey: null,
              ...(row.value.trim() ? { value: row.value } : {}),
              ...(keepsValue(row) ? { hasValue: true } : {}),
            },
    );
}

/** Why one row's name is wrong, or undefined. `names` are all filled names, in order. */
export function nameError(row: VariableRow, names: string[]): string | undefined {
  const name = row.envVar.trim();
  if (!name) return undefined;
  if (!ENV_NAME.test(name)) return "Letters, digits and underscores only, not starting with a digit";
  if (names.indexOf(name) !== names.lastIndexOf(name)) return "This name is used twice";
  return undefined;
}

export type SectionId = "details" | "variables" | "sharing";

/** Problems that stop a draft from saving, by form section. */
export function draftIssues(name: string, rows: VariableRow[]): Array<{ section: SectionId; message: string }> {
  const issues: Array<{ section: SectionId; message: string }> = [];
  if (!name.trim()) issues.push({ section: "details", message: "Give the variable set a name." });
  const filled = rows.filter((row) => row.envVar.trim());
  const names = filled.map((row) => row.envVar.trim());
  if (rows.some(lacksName)) {
    issues.push({ section: "variables", message: "Name every variable, or remove the rows without a name." });
  } else if (!filled.length) issues.push({ section: "variables", message: "Add at least one variable." });
  if (filled.some((row) => !ENV_NAME.test(row.envVar.trim()))) {
    issues.push({ section: "variables", message: "Fix the variable names marked in red." });
  }
  const duplicate = names.find((value, index) => names.indexOf(value) !== index);
  if (duplicate) issues.push({ section: "variables", message: `${duplicate} appears twice.` });
  for (const row of filled) {
    const missingSource =
      row.source === "connection"
        ? !row.connectionId
        : row.source === "secret"
          ? !row.secretKey.trim() && !row.secretRef
          : !row.value.trim() && !keepsValue(row);
    if (missingSource) {
      issues.push({
        section: "variables",
        message:
          row.source === "value" && row.storedName
            ? `Enter the value of ${row.envVar.trim()} again. A stored value is not copied to another set or name.`
            : `Choose where ${row.envVar.trim()} comes from.`,
      });
    }
  }
  return issues;
}

export interface ConnectionLike {
  id: string;
  name: string;
  connectorSlug: string;
  hasCredential: boolean;
}

/**
 * Variables whose value would be empty: their connection has no credential. A connection
 * that is not in the list is one the viewer cannot see, as the API does not delete one that
 * a variable set uses.
 */
export function brokenVariables(
  mapping: Pick<EnvMappingRecord, "mappings">,
  connections: Map<string, ConnectionLike> | null,
): string[] {
  return mapping.mappings
    .filter((entry) => connections?.get(entry.connectionId ?? "")?.hasCredential === false)
    .map((entry) => entry.envVar);
}

export type EnvState = "in_use" | "unused" | "attention";

/** A broken variable needs attention whether or not a worker uses it yet. */
export function envState(broken: number, users: number): EnvState {
  if (broken) return "attention";
  return users ? "in_use" : "unused";
}

export const ENV_STATUS: Record<
  EnvState,
  { label: string; tone: "success" | "neutral" | "warning"; shape: "solid" | "dashed" | "alert" }
> = {
  in_use: { label: "In use", tone: "success", shape: "solid" },
  unused: { label: "Unused", tone: "neutral", shape: "dashed" },
  attention: { label: "Needs attention", tone: "warning", shape: "alert" },
};

/** "GITLAB_TOKEN, SLACK_URL and 2 more". */
export function variableSummary(mapping: Pick<EnvMappingRecord, "mappings">, max = 2): string {
  const names = mapping.mappings.map((entry) => entry.envVar);
  if (!names.length) return "No variables";
  if (names.length <= max + 1) return names.join(", ");
  return `${names.slice(0, max).join(", ")} and ${names.length - max} more`;
}
