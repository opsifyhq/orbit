// Presentation rules for the review of a proposed Git change (#659). Pure, so they can
// be tested without a browser: what counts as generated, how a patch becomes rows, how
// invisible characters are made visible, and what stops a review from being complete.
import type { components } from "@orbit/api-client";

export type ApprovalReview = components["schemas"]["ApprovalReview"];
export type ReviewFile = components["schemas"]["ReviewFile"];
export type ReviewCheck = components["schemas"]["ReviewCheck"];

/**
 * Characters that change how text reads without showing: controls, zero-width and other
 * invisible characters (Unicode tags and variation selectors too) and the bidirectional
 * marks that can reorder text on screen.
 */
const INVISIBLE =
  /[\p{Default_Ignorable_Code_Point}\u0000-\u0008\u000b-\u001f\u007f-\u009f\u2028\u2029\ufff9-\ufffb]/gu;

/**
 * The text with every invisible character written out as ⟨U+XXXX⟩. Every text that someone
 * reads before they approve goes through here.
 */
export function visibleText(text: string): { text: string; hidden: number } {
  let hidden = 0;
  const shown = text.replace(/\r\n/g, "\n").replace(INVISIBLE, (char) => {
    hidden += 1;
    return `⟨U+${char.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}⟩`;
  });
  return { text: shown, hidden };
}

/** The visible text in parts: `words` says a run of written-out characters to a screen reader. */
export function visibleParts(text: string): Array<{ text: string; words?: string }> {
  // With a group in the pattern, `split` puts what it matched at the odd places.
  const parts = visibleText(text).text.split(/((?:⟨U\+[0-9A-F]{4,6}⟩)+)/);
  return parts.map((part, index) => {
    if (index % 2 === 0) return { text: part };
    const codes = part.slice(1, -1).split("⟩⟨");
    return {
      text: part,
      words: `${codes.length === 1 ? "invisible character" : `${codes.length} invisible characters`} ${codes.join(" ")}`,
    };
  });
}

const GENERATED_NAMES = new Set([
  "package-lock.json",
  "pnpm-lock.yaml",
  "yarn.lock",
  "bun.lockb",
  "Cargo.lock",
  "Gemfile.lock",
  "poetry.lock",
  "uv.lock",
  "composer.lock",
  "go.sum",
]);
const GENERATED_DIRS = new Set(["node_modules", "vendor", "dist", "build", "__snapshots__"]);
const GENERATED_SUFFIXES = [".min.js", ".min.css", ".map", ".snap", ".pb.go", "_pb2.py", ".g.dart"];

/**
 * Files a tool usually writes: lockfiles, bundles, vendored code, snapshots. Decided from
 * the path alone and only used to fold the file; it is still listed, counted and readable.
 * The repository's own `linguist-generated` attribute is ignored, because the agent can
 * set it.
 */
export function isGenerated(path: string): boolean {
  const parts = path.split("/");
  const name = parts[parts.length - 1];
  return (
    GENERATED_NAMES.has(name) ||
    parts.slice(0, -1).some((part) => GENERATED_DIRS.has(part)) ||
    GENERATED_SUFFIXES.some((suffix) => name.endsWith(suffix))
  );
}

export type PatchRow = {
  kind: "hunk" | "add" | "del" | "context" | "note";
  text: string;
  oldLine?: number;
  newLine?: number;
  /** Invisible characters written out in `text`. */
  hidden: number;
};

/** A unified diff without file header as rows with line numbers. */
export function patchRows(patch: string): PatchRow[] {
  const rows: PatchRow[] = [];
  let oldLine = 0;
  let newLine = 0;
  const lines = patch.split("\n");
  if (lines[lines.length - 1] === "") lines.pop();
  for (const line of lines) {
    const hunk = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
    if (hunk) {
      oldLine = Number(hunk[1]);
      newLine = Number(hunk[2]);
      rows.push({ kind: "hunk", ...visibleText(line) });
      continue;
    }
    const shown = visibleText(line.slice(1));
    if (line.startsWith("+")) {
      rows.push({ kind: "add", newLine: newLine++, ...shown });
    } else if (line.startsWith("-")) {
      rows.push({ kind: "del", oldLine: oldLine++, ...shown });
    } else if (line.startsWith("\\")) {
      rows.push({ kind: "note", ...visibleText(line.slice(2)) });
    } else {
      rows.push({ kind: "context", oldLine: oldLine++, newLine: newLine++, ...shown });
    }
  }
  return rows;
}

/** Why this file is not shown in full here; null when it is. */
export function fileGap(file: ReviewFile): string | null {
  if (file.redacted) {
    return "A credential ORBIT holds appeared in this file and was removed from the view, so the text here is not the text that would be written.";
  }
  if (file.patch !== null && file.patch !== undefined) return null;
  if (file.change === "deleted") return null;
  if (file.kind === "submodule") {
    // A pointer on every side is described by its IDs; a submodule replaced by a file is not.
    const pointer = [file.oldMode, file.newMode].every((mode) => !mode || mode === "160000");
    return pointer ? null : "A submodule and a file were swapped here; the file's content is not shown.";
  }
  if (file.oldId && file.oldId === file.newId) return null;
  switch (file.withheld) {
    case "binary":
      return "Binary content cannot be shown here.";
    case "too_large":
      return "This file is too large to show here.";
    case "budget":
      return "The change as a whole is too large to show every file here.";
    default:
      return "The worker did not include this file's content.";
  }
}

/** A changed file mode in words, such as "now executable"; null when it did not change. */
export function modeChange(file: ReviewFile): string | null {
  const { oldMode, newMode } = file;
  if (!oldMode || !newMode || oldMode === newMode) return null;
  if (oldMode === "100644" && newMode === "100755") return "now executable";
  if (oldMode === "100755" && newMode === "100644") return "no longer executable";
  if (newMode === "120000") return "now a symbolic link";
  if (oldMode === "120000") return "no longer a symbolic link";
  if (newMode === "160000") return "now a submodule";
  return `mode ${oldMode} → ${newMode}`;
}

export function reviewTotals(files: ReviewFile[]) {
  let additions = 0;
  let deletions = 0;
  let uncounted = 0;
  for (const file of files) {
    if (typeof file.additions === "number" && typeof file.deletions === "number") {
      additions += file.additions;
      deletions += file.deletions;
    } else {
      uncounted += 1;
    }
  }
  return { files: files.length, additions, deletions, uncounted };
}

/** "3 files, +10 −2", with the files that have no line counts named separately. */
export function totalsLine(files: ReviewFile[], omitted = 0): string {
  const totals = reviewTotals(files);
  const parts = [
    `${totals.files} ${totals.files === 1 ? "file" : "files"}`,
    `+${totals.additions} −${totals.deletions}`,
  ];
  if (totals.uncounted) parts.push(`${totals.uncounted} without line counts`);
  if (omitted) parts.push(`${omitted} more not listed`);
  return parts.join(", ");
}

/** What approving does, in one sentence per kind of request. */
export function decisionSentence(
  review: Pick<ApprovalReview, "operation" | "branch" | "base" | "repository"> & { codeHost?: string },
): string {
  switch (review.operation) {
    case "repo.deliver":
      return `Approving creates exactly this commit, pushes it to ${review.branch} on ${review.repository} and opens a ${review.codeHost === "gitlab" ? "merge" : "pull"} request into ${review.base}. This one decision covers the three steps. It does not merge anything.`;
    case "repo.commit":
      return `Approving creates one commit on ${review.branch} in the agent's checkout, with exactly the staged files below. Nothing leaves the worker yet.`;
    case "repo.push":
      return `Approving pushes exactly this commit to ${review.branch} on ${review.repository}.`;
    case "merge_requests.create":
      return `Approving opens a merge request from ${review.branch} into ${review.base} on ${review.repository}. It does not merge it.`;
    default:
      return `Approving opens a pull request from ${review.branch} into ${review.base} on ${review.repository}.`;
  }
}

export type CheckView = { label: string; tone: "success" | "warning" | "destructive"; detail: string };

/** A check state in words. Only "passed" vouches for the proposed revision. */
export function checkView(check: ReviewCheck): CheckView {
  switch (check.state) {
    case "passed":
      return { label: "Passed", tone: "success", detail: "on this commit" };
    case "other_revision":
      return {
        label: "Not for this commit",
        tone: "warning",
        detail: check.commit ? `passed on ${check.commit.slice(0, 12)}, an earlier commit` : "passed on another commit",
      };
    case "missing":
      return {
        label: "No result",
        tone: "warning",
        detail: "not reported, or the worker has no toolchain for this check",
      };
    case "failed":
      return {
        label: "Failed",
        tone: "destructive",
        detail: typeof check.exitCode === "number" ? `exit code ${check.exitCode}` : "the command failed",
      };
    case "stale":
      return { label: "Out of date", tone: "warning", detail: "the files changed after it ran" };
    default:
      return {
        label: check.state.replaceAll("_", " ").replace(/^./, (c) => c.toUpperCase()),
        tone: "warning",
        detail: "the check did not finish",
      };
  }
}

/**
 * What still stands between this request and a confirmation in the web app; empty when
 * the reviewer has been shown the whole change.
 */
export function reviewGaps(review: ApprovalReview): string[] {
  if (!review.evidence) return ["The worker supplied no diff for this request."];
  const gaps: string[] = [];
  const omitted = review.evidence.filesOmitted ?? 0;
  if (omitted) gaps.push(`${omitted} changed ${omitted === 1 ? "file is" : "files are"} not listed.`);
  for (const file of review.evidence.files) {
    const gap = fileGap(file);
    if (gap) gaps.push(`${visibleText(file.path).text}: ${gap}`);
  }
  return gaps;
}

/** An approval that ended before its deadline was withdrawn, not timed out. */
export function endedEarly(approval: { status: string; decidedAt?: string | null; expiresAt?: string | null }): boolean {
  return (
    approval.status === "expired" &&
    Boolean(approval.decidedAt && approval.expiresAt) &&
    new Date(approval.decidedAt as string).getTime() < new Date(approval.expiresAt as string).getTime()
  );
}
