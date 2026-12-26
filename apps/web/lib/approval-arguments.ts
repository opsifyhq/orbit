// What an approval request shows of a tool call's arguments. The worker keeps arguments up to
// 64 KiB whole; larger ones arrive as a string holding the head and the tail with the left-out
// middle named, plus `argumentsBytes` and `argumentsTruncated`. Approvals created by older
// workers carry a string cut at 4000 bytes and no flag: any string is treated as truncated.

import { visibleText } from "./git-review.ts";
import { capabilityLabel } from "./presentation.ts";

export type ApprovalArguments = {
  /** The arguments as an object, for the summary rows; empty when truncated. */
  args: Record<string, unknown>;
  /** Text for the full-arguments view, with invisible characters written out. */
  text: string;
  truncated: boolean;
  /** Size of the original serialised arguments, when the worker reported it. */
  bytes?: number;
};

export function approvalArguments(action: {
  arguments?: unknown;
  argumentsBytes?: unknown;
  argumentsTruncated?: unknown;
}): ApprovalArguments {
  const bytes = typeof action.argumentsBytes === "number" ? action.argumentsBytes : undefined;
  const raw = action.arguments;
  if (typeof raw === "string") {
    return { args: {}, text: visibleText(raw).text, truncated: true, bytes };
  }
  const args =
    raw && typeof raw === "object" && !Array.isArray(raw) ? (raw as Record<string, unknown>) : {};
  const text = raw === undefined || raw === null ? "" : visibleText(JSON.stringify(raw, null, 2)).text;
  return { args, text, truncated: action.argumentsTruncated === true, bytes };
}

/** The warning shown above truncated arguments; null when they are complete. */
export function truncationNotice(value: ApprovalArguments): string | null {
  if (!value.truncated) return null;
  const size = value.bytes === undefined ? "" : `, ${value.bytes.toLocaleString("en-US")} bytes`;
  return `This call's arguments are too long to show in full${size}. Only the start and the end are shown below; approving allows the whole call, including the part left out.`;
}

/** A summary-row value, cut with a visible marker when it is longer than `limit` characters. */
export function rowValue(value: unknown, limit = 1000): string {
  const text = String(value);
  const shown = visibleText(text.slice(0, limit)).text;
  return text.length <= limit ? shown : `${shown}… (truncated; see Full arguments)`;
}

/**
 * Missing evidence blocks only the Git writes that need reviewed objects: a commit, a
 * push, a pull request (GitHub) or merge request (GitLab), and the three as one combined
 * delivery. A GitLab proposal is version 2: it names the project by instance and id
 * around the same Git change.
 */
export function gitReview(raw: unknown) {
  const action = (raw ?? {}) as Record<string, unknown>;
  const op = String(action.capability);
  const gitlab = action.connector === "gitlab";
  const reviewed = ["repo.commit", "repo.push", "repo.deliver", gitlab ? "merge_requests.create" : "pulls.create"];
  if (!reviewed.includes(op) || action.connector === "harness") return null;
  const outer = (action.proposal ?? {}) as Record<string, unknown>;
  const proposal = (gitlab ? (outer.change ?? {}) : outer) as Record<string, unknown>;
  const versioned = gitlab
    ? outer.version === 2 && proposal.version === 2 && typeof outer.repositoryId === "number" && outer.repositoryId > 0
    : action.connector === "github" && proposal.version === 1;
  const tree = op === "repo.commit";
  const oid = tree ? proposal.tree : proposal.head;
  if (!versioned || proposal.operation !== op ||
      action.argumentsTruncated !== false || typeof action.proposalDigest !== "string" ||
      !/^[0-9a-f]{64}$/.test(action.proposalDigest) ||
      ![proposal.baseSha, proposal.head, proposal.tree].every((v) => typeof v === "string" && /^[0-9a-f]{40}$/.test(v)) ||
      typeof oid !== "string" || typeof proposal.repository !== "string" ||
      typeof proposal.branch !== "string" || typeof proposal.base !== "string") {
    return { blocked: true } as const;
  }
  return {
    blocked: false, tree, oid, repository: proposal.repository, branch: proposal.branch,
    base: proposal.base, baseSha: String(proposal.baseSha), digest: action.proposalDigest,
  } as const;
}

const KNOWN_CAPABILITIES = new Set([
  "repo.commit",
  "repo.push",
  "repo.deliver",
  "pulls.create",
  "merge_requests.create",
  "issues.comment",
  "issues.update",
  "issues.create",
]);

/**
 * The repository or project a call names, read as the worker reads it: an agent can send the
 * other code host's name too, and that one has no effect. Empty when it names none.
 */
function namedRepository(args: Record<string, unknown>, connector: string | undefined): string {
  const text = (key: string) => (typeof args[key] === "string" ? (args[key] as string) : "");
  if (connector === "gitlab") return text("project") || text("projectId");
  if (connector === "github") {
    const [owner, repo] = [text("owner"), text("repo")];
    if (owner || repo) return owner && repo ? `${owner}/${repo}` : "";
    return text("repository").includes("/") ? text("repository") : "";
  }
  return [args.owner, args.repo ?? args.project].filter(Boolean).join("/");
}

function issueNumber(args: Record<string, unknown>, connector: string | undefined): unknown {
  return connector === "gitlab" ? (args.iid ?? args.number) : args.number;
}

/** A field an update sets, also when it takes away what was there. */
function setTo(value: unknown): unknown {
  if (Array.isArray(value)) return value.join(", ") || "(none)";
  return value === "" ? "(empty)" : value;
}

/**
 * The summary rows of an approval request: where the action happens and what it carries,
 * in words, so two requests for different targets never look the same. A capability
 * without rows of its own lists its plain arguments (text, numbers, yes or no); nested
 * values stay under "Full arguments".
 */
export function actionRows(
  capability: string | undefined,
  args: Record<string, unknown>,
  resolved: boolean,
  connector?: string,
): Array<[string, string]> {
  const rows: Array<[string, string]> = [];
  const push = (label: string, value: unknown, limit?: number) => {
    if (value !== undefined && value !== null && String(value).trim() !== "") {
      rows.push([label, rowValue(value, limit)]);
    }
  };
  // Where it happens comes first: the same action on another repository is another decision.
  // A reviewed Git change shows the repository the broker resolved instead (#659, #697).
  const gitlab = connector === "gitlab";
  const repository = namedRepository(args, connector);
  if (!resolved) push("repository", repository);
  if (!resolved && !repository && (gitlab || connector === "github") && capability?.startsWith("issues.")) {
    push("repository", "Not named, so the connection's default");
  }
  if (capability === "repo.commit") push("message", args.message);
  if (capability === "repo.push") push("branch", args.branch);
  if (capability === "repo.deliver") {
    // Everything the one decision covers: the commit, where it is pushed, and the request.
    push("commit message", args.message);
    push("branch", args.branch);
    push(gitlab ? "merge request" : "pull request", args.title);
    push(gitlab ? "target branch" : "base", args.base);
    push("draft", args.draft);
    push("description", args.body, 300);
  }
  if (capability === "pulls.create") {
    push("title", args.title);
    push("head", args.head);
    push("base", args.base);
    push("draft", args.draft);
    push("description", args.body, 300);
  }
  if (capability === "merge_requests.create") {
    push("title", args.title);
    push("source branch", args.sourceBranch ?? args.source_branch);
    push("target branch", args.targetBranch ?? args.target_branch);
    push("draft", args.draft);
    push("description", args.description ?? args.body, 300);
  }
  if (capability?.startsWith("issues.")) push("number", issueNumber(args, connector));
  if (capability === "issues.update" || capability === "issues.create") {
    // The title tells two requests apart: two new issues have no number yet.
    push("title", args.title, 300);
    push("state", gitlab ? args.state_event : args.state);
    push("labels", setTo(args.labels));
    push("assignees", setTo(gitlab ? args.assigneeIds : args.assignees));
    if (gitlab) push("confidential", args.confidential);
    push("description", setTo(gitlab ? args.description : args.body), 300);
  }
  if (capability === "issues.comment") push("body", args.body);
  if (capability && KNOWN_CAPABILITIES.has(capability)) return rows;

  // Any other action: its plain arguments, so the channel, address or name is in view.
  const inRepository = new Set(repository ? ["owner", "repo", "project", ...(gitlab ? ["projectId"] : [])] : []);
  const shown = new Set(rows.map(([label]) => label));
  for (const [key, value] of Object.entries(args)) {
    if (rows.length >= 8) break;
    if (inRepository.has(key) || shown.has(key)) continue;
    if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
      push(visibleText(humanKey(key)).text, value, 300);
    }
  }
  return rows;
}

/** "chat_id" and "chatId" both read "chat id". */
function humanKey(key: string): string {
  return key
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/[_-]+/g, " ")
    .toLowerCase();
}

/** What a request asks for, in a few words: "Comment on issue #42". */
export function approvalTitle(requestedAction: unknown): string {
  return visibleText(actionTitle(requestedAction)).text;
}

function actionTitle(requestedAction: unknown): string {
  const action = (requestedAction ?? {}) as { capability?: string; connector?: string; arguments?: unknown };
  const args = approvalArguments(action).args;
  const number = issueNumber(args, action.connector);
  switch (action.capability) {
    case "repo.commit":
      return `Commit changes${args.message ? `: ${String(args.message).slice(0, 80)}` : ""}`;
    case "repo.push":
      return `Push branch${args.branch ? ` ${args.branch}` : ""}`;
    case "repo.deliver":
      return `Commit, push and open ${action.connector === "gitlab" ? "merge" : "pull"} request${args.title ? `: ${String(args.title).slice(0, 80)}` : ""}`;
    case "pulls.create":
      return `Open pull request${args.title ? `: ${String(args.title).slice(0, 80)}` : ""}`;
    case "merge_requests.create":
      return `Open merge request${args.title ? `: ${String(args.title).slice(0, 80)}` : ""}`;
    case "issues.comment":
      return `Comment on issue${number ? ` #${number}` : ""}`;
    case "issues.update":
      return `Update issue${number ? ` #${number}` : ""}`;
    case "issues.create":
      return `Create issue${args.title ? `: ${String(args.title).slice(0, 80)}` : ""}`;
    default:
      return capabilityLabel(action.capability);
  }
}
