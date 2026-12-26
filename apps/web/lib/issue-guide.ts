/** What differs between reading one issue from GitHub and from GitLab. */

import { gitlabProjectInScope, gitlabWebRoot, parseGitlabIssueTarget, type GitlabIssueTarget } from "./gitlab-issue-link.ts";

export type IssueTarget = GitlabIssueTarget;

/** The issue as the worker returned it. */
export interface IssueFacts {
  title: string;
  project: string;
  number: number;
  status: string;
  url?: string;
}

export interface IssueGuideHost {
  slug: "github" | "gitlab";
  name: string;
  /** "pull requests" or "merge requests". */
  requests: string;
  /** The name of the draft this browser tab keeps. */
  draft: string;
  /** The label, and the start of the name, of the reader agent. */
  readerLabel: "githubIssueReader" | "gitlabIssueReader";
  readerName: string;
  description: string;
  field: string;
  /** The instance a connection points at, or null when it names none. */
  root: (config: unknown) => string | null;
  placeholder: (root: string | null) => string;
  parse: (text: string, root: string) => IssueTarget | null;
  /** What to say about a text that is no issue on `root`. */
  refusal: (root: string) => string;
  inScope: (config: unknown, project: string) => boolean;
  payload: (connectionId: string, issue: IssueTarget) => Record<string, unknown>;
  facts: (output: unknown) => IssueFacts | null;
}

const GITHUB = "https://github.com";

export const GITHUB_GUIDE: IssueGuideHost = {
  slug: "github",
  name: "GitHub",
  requests: "pull requests",
  draft: "issue-guide",
  readerLabel: "githubIssueReader",
  readerName: "Issue reader",
  description:
    "Check an issue’s title, status and comment count. A mock worker makes a real GitHub request. No model or provider access is needed.",
  field: "GitHub issue URL",
  root: () => GITHUB,
  placeholder: () => `For example: ${GITHUB}/owner/repo/issues/42`,
  parse: (text) => {
    const match = /^https:\/\/github\.com\/([\w-]+)\/([\w.-]+)\/issues\/([1-9]\d{0,9})\/?$/.exec(text.trim());
    if (!match || Number(match[3]) > 4294967295 || match[1].length > 100 || match[2].length > 100) return null;
    if (match[2] === "." || match[2] === "..") return null;
    return { project: `${match[1]}/${match[2]}`, number: Number(match[3]) };
  },
  refusal: () => "Paste a github.com issue link with a positive issue number.",
  inScope: (config, project) => {
    const { allowedRepositories } = (config ?? {}) as { allowedRepositories?: unknown };
    const allowed = Array.isArray(allowedRepositories)
      ? allowedRepositories.filter((item): item is string => typeof item === "string" && !!item.trim())
      : [];
    return !allowed.length || allowed.some((item) => item.trim().toLowerCase() === project.toLowerCase());
  },
  payload: (connectionId, { project, number }) => {
    const [owner, repo] = project.split("/");
    return { githubIssueLookup: { connectionId, owner, repo, number } };
  },
  facts: (output) => {
    const issue = (
      output as {
        githubIssue?: { title: string; repository: string; number: number; state: string; comments: number };
      } | null
    )?.githubIssue;
    return issue
      ? {
          title: issue.title,
          project: issue.repository,
          number: issue.number,
          status: `${issue.state} · ${issue.comments} ${issue.comments === 1 ? "comment" : "comments"}`,
          url: `${GITHUB}/${issue.repository}/issues/${issue.number}`,
        }
      : null;
  },
};

export const GITLAB_GUIDE: IssueGuideHost = {
  slug: "gitlab",
  name: "GitLab",
  requests: "merge requests",
  draft: "gitlab-issue-guide",
  readerLabel: "gitlabIssueReader",
  readerName: "GitLab issue reader",
  description:
    "Check an issue’s title and status on your GitLab instance. A mock worker makes one real request to the instance the connection points at. No model or provider access is needed.",
  field: "GitLab issue URL or reference",
  root: gitlabWebRoot,
  placeholder: (root) => `${root || "https://gitlab.example.com"}/group/project/-/issues/42`,
  parse: parseGitlabIssueTarget,
  refusal: (root) =>
    `Paste an issue link from ${root}, such as ${root}/group/project/-/issues/42. If you reach GitLab at another address, enter the issue as group/project#42.`,
  inScope: gitlabProjectInScope,
  payload: (connectionId, { project, number }) => ({ gitlabIssueLookup: { connectionId, project, number } }),
  facts: (output) => {
    const issue = (
      output as {
        gitlabIssue?: { title: string; project: string; number: number; state?: string | null; url?: string | null };
      } | null
    )?.gitlabIssue;
    return issue
      ? {
          title: issue.title,
          project: issue.project,
          number: issue.number,
          status: issue.state ?? "",
          url: issue.url && /^https?:\/\//i.test(issue.url) ? issue.url : undefined,
        }
      : null;
  },
};
