/**
 * Typed artifacts (ADR 0029) for reading. The control plane checked the content against
 * its kind when it was stored; what this build cannot read as that kind is shown as JSON
 * instead of being guessed at.
 */

export type Severity = "info" | "low" | "medium" | "high" | "critical";
export type CheckResult = "passed" | "failed" | "not_run";

export type ArtifactContent =
  | { kind: "finding_set"; findings: { id: string; title: string; severity: Severity; subject?: string; detail?: string }[] }
  | { kind: "inventory"; items: { kind: string; name: string; attributes: [string, string][] }[] }
  | { kind: "report"; title: string; sections: { heading: string; body: string }[] }
  | { kind: "plan"; goal: string; steps: { id: string; action: string; after: string[] }[] }
  | { kind: "verification_result"; subject: string; checks: { name: string; result: CheckResult; detail?: string }[] };

const KIND_LABELS: Record<string, string> = {
  finding_set: "Findings",
  inventory: "Inventory",
  report: "Report",
  plan: "Plan",
  verification_result: "Verification",
};

export function artifactKindLabel(kind: string): string {
  return KIND_LABELS[kind] ?? kind;
}

const SEVERITIES: readonly string[] = ["info", "low", "medium", "high", "critical"];
const RESULTS: readonly string[] = ["passed", "failed", "not_run"];

type Fields = Record<string, unknown>;
const isText = (value: unknown): value is string => typeof value === "string";
const isOptionalText = (value: unknown) => value === undefined || isText(value);

/** The list under `key` when every entry is an object that `fits`, or null. */
function listOf(value: Fields, key: string, fits: (entry: Fields) => boolean): Fields[] | null {
  const list = value[key];
  if (!Array.isArray(list)) return null;
  return list.every((entry) => entry && typeof entry === "object" && !Array.isArray(entry) && fits(entry as Fields))
    ? (list as Fields[])
    : null;
}

/** The content as its kind, or null when this build cannot read it as that. */
export function readArtifact(kind: string, version: number, content: unknown): ArtifactContent | null {
  if (version !== 1 || !content || typeof content !== "object" || Array.isArray(content)) return null;
  const value = content as Fields;
  switch (kind) {
    case "finding_set": {
      const findings = listOf(
        value,
        "findings",
        (entry) =>
          isText(entry.id) &&
          isText(entry.title) &&
          isText(entry.severity) &&
          SEVERITIES.includes(entry.severity) &&
          isOptionalText(entry.subject) &&
          isOptionalText(entry.detail),
      );
      return findings && ({ kind, findings } as unknown as ArtifactContent);
    }
    case "inventory": {
      const items = listOf(
        value,
        "items",
        (entry) =>
          isText(entry.kind) &&
          isText(entry.name) &&
          (entry.attributes === undefined ||
            (Boolean(entry.attributes) &&
              typeof entry.attributes === "object" &&
              Object.values(entry.attributes as object).every(isText))),
      );
      return (
        items && {
          kind,
          items: items.map((item) => ({
            kind: item.kind as string,
            name: item.name as string,
            attributes: Object.entries((item.attributes ?? {}) as Record<string, string>),
          })),
        }
      );
    }
    case "report": {
      const sections = listOf(value, "sections", (entry) => isText(entry.heading) && isText(entry.body));
      return sections && isText(value.title)
        ? ({ kind, title: value.title, sections } as unknown as ArtifactContent)
        : null;
    }
    case "plan": {
      const steps = listOf(
        value,
        "steps",
        (entry) =>
          isText(entry.id) &&
          isText(entry.action) &&
          (entry.after === undefined || (Array.isArray(entry.after) && entry.after.every(isText))),
      );
      return steps && isText(value.goal)
        ? {
            kind,
            goal: value.goal,
            steps: steps.map((step) => ({
              id: step.id as string,
              action: step.action as string,
              after: (step.after ?? []) as string[],
            })),
          }
        : null;
    }
    case "verification_result": {
      const checks = listOf(
        value,
        "checks",
        (entry) =>
          isText(entry.name) && isText(entry.result) && RESULTS.includes(entry.result) && isOptionalText(entry.detail),
      );
      return checks && isText(value.subject)
        ? ({ kind, subject: value.subject, checks } as unknown as ArtifactContent)
        : null;
    }
    default:
      return null;
  }
}

/** Where an artifact stands, in words: never only a colour. */
export function artifactState(
  artifact: { revokedAt?: string | null; expiredAt?: string | null },
  digestMatches?: boolean | null,
) {
  if (artifact.revokedAt) return "revoked" as const;
  if (artifact.expiredAt) return "expired" as const;
  if (digestMatches === false) return "changed" as const;
  return "stored" as const;
}

export function formatBytes(bytes: number): string {
  return bytes < 1024 ? `${bytes} B` : `${(bytes / 1024).toFixed(1)} KB`;
}
