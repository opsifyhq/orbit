/** What the GitHub and GitLab issue guides share. */

interface ListedAgent {
  id: string;
  status: string;
  labels?: unknown;
}

/** The reader agent a guide made for a connection, by its label. An archived one cannot run. */
export function issueReader<T extends ListedAgent>(
  agents: readonly T[] | undefined,
  label: "githubIssueReader" | "gitlabIssueReader",
  connectionId: string | undefined,
): T | undefined {
  if (!connectionId) return undefined;
  return agents?.find(
    (agent) =>
      agent.status !== "archived" &&
      (agent.labels as Record<string, string> | null | undefined)?.[label] === connectionId,
  );
}

export interface RequestKey {
  key: string;
  /** What this key starts. */
  of: string;
}

/** The key of a start: the last one again after a lost answer, a new one once something else is started. */
export function requestKeyFor(current: RequestKey | null, of: string, create: () => string): RequestKey {
  return current?.of === of ? current : { key: create(), of };
}
