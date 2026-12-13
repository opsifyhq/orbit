/** The web address of a GitLab instance, from a connection's configuration. */
export function gitlabWebRoot(config: unknown): string {
  const { cloneBaseUrl, baseUrl } = (config ?? {}) as { cloneBaseUrl?: unknown; baseUrl?: unknown };
  const clone = typeof cloneBaseUrl === "string" ? cloneBaseUrl.trim() : "";
  const api = typeof baseUrl === "string" ? baseUrl.trim() : "";
  const root = clone || api.replace(/\/+$/, "").replace(/\/api\/v4$/, "") || "https://gitlab.com";
  return root.replace(/\/+$/, "");
}

export type GitlabIssueTarget = { project: string; number: number };

/**
 * The project and issue number of an issue link on the instance at `root`. Null for
 * a link elsewhere, so a path is never read against an instance it is not on.
 */
export function parseGitlabIssueLink(link: string, root: string): GitlabIssueTarget | null {
  const text = link.trim();
  const prefix = root.replace(/\/+$/, "") + "/";
  if (!/^https?:\/\//i.test(text) || text.slice(0, prefix.length).toLowerCase() !== prefix.toLowerCase()) return null;
  const match = /^((?:[\w.-]+\/)+[\w.-]+)\/-\/issues\/([1-9]\d{0,9})\/?$/.exec(text.slice(prefix.length));
  if (!match || Number(match[2]) > 4294967295 || match[1].length > 512) return null;
  if (match[1].split("/").some((part) => part === "." || part === "..")) return null;
  return { project: match[1], number: Number(match[2]) };
}

/**
 * Whether the connection's `allowedProjects` includes the project. No list allows
 * all. (`allowedGroups` bounds group tools, not which project is read.)
 */
export function gitlabProjectInScope(config: unknown, project: string): boolean {
  const { allowedProjects } = (config ?? {}) as { allowedProjects?: unknown };
  const projects = Array.isArray(allowedProjects)
    ? allowedProjects
        .filter((item): item is string => typeof item === "string" && !!item.trim())
        .map((item) => item.trim().replace(/^\/+|\/+$/g, "").toLowerCase())
    : [];
  return !projects.length || projects.includes(project.toLowerCase());
}
