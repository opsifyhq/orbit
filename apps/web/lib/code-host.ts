/**
 * "General work first" (#950): the fields that only matter for work on a code host are
 * shown when the agent, or one agent of the team, has a GitHub or GitLab connection.
 * Nothing is asked about a repository of an agent that cannot reach one.
 *
 * Every answer has three values: true, false, and undefined while what decides it is
 * still loading or could not be read. Undefined never shows a field and never hides one
 * that holds a value.
 *
 * Kept free of React and of the `@/` alias so plain `node --test` tests can import it.
 */
import { teamWorksOnCode } from "./team-code-work.ts";

/** The connector slugs of the code hosts, as the connector catalogue names them. */
export const CODE_HOST_SLUGS = ["github", "gitlab"] as const;
export type CodeHostSlug = (typeof CODE_HOST_SLUGS)[number];

const isCodeHost = (slug: string | null | undefined): boolean =>
  CODE_HOST_SLUGS.includes(slug as CodeHostSlug);

type SpecLike = { connectors?: ReadonlyArray<{ connector?: string | null }> | null };
type ConnectionLike = { id: string; connectorSlug: string };

/** Whether an agent has a GitHub or GitLab connector. Undefined while the agent is not loaded. */
export function agentHasCodeHost(spec: SpecLike | null | undefined): boolean | undefined {
  if (!spec) return undefined;
  return (spec.connectors ?? []).some((binding) => isCodeHost(binding.connector));
}

type TeamDefinitionLike = {
  mode?: string | null;
  steps?: ReadonlyArray<{ agentId?: string | null }> | null;
  workflow?: { nodes?: ReadonlyArray<{ agentId?: string | null }> | null } | null;
  connectionIds?: readonly string[] | null;
  repository?: string | null;
  branch?: string | null;
  repositories?: readonly unknown[] | null;
  workSource?: unknown;
};

/** The agents of a team: the listed ones and the ones on its workflow steps, each once. */
export function teamAgentIds(definition: TeamDefinitionLike | null | undefined): string[] {
  const ids = [
    ...(definition?.steps ?? []).map((step) => step.agentId),
    ...(definition?.workflow?.nodes ?? []).map((node) => node.agentId),
  ].filter((id): id is string => Boolean(id));
  return [...new Set(ids)];
}

/**
 * Whether a team works with a code host: it is set up for code (a repository, branch or
 * work source is saved, the rule Team Studio uses), one of its own connections is GitHub
 * or GitLab, or one of its agents has such a connector. `memberSpecs` holds one entry
 * per agent of `teamAgentIds`, undefined for an agent that is not loaded.
 */
export function teamHasCodeHost(input: {
  definition: TeamDefinitionLike | null | undefined;
  memberSpecs: ReadonlyArray<SpecLike | null | undefined>;
  /** The organization's connections; undefined while they are not loaded. */
  connections: readonly ConnectionLike[] | undefined;
}): boolean | undefined {
  const { definition, memberSpecs, connections } = input;
  if (!definition) return undefined;
  if (teamWorksOnCode(definition)) return true;
  const members = memberSpecs.map(agentHasCodeHost);
  if (members.includes(true)) return true;
  const own = definition.connectionIds ?? [];
  if (own.length && connections?.some((connection) => own.includes(connection.id) && isCodeHost(connection.connectorSlug))) {
    return true;
  }
  if (members.includes(undefined) || (own.length > 0 && !connections)) return undefined;
  return false;
}

/**
 * Whether the Repository field is shown. A field that holds a value is always shown, so
 * what is submitted is always on screen; otherwise only when a code host is known.
 */
export function showsRepositoryField(value: string, hasCodeHost: boolean | undefined): boolean {
  return value.trim() !== "" || hasCodeHost === true;
}

/**
 * Which "Read an issue" entries are offered: one per code host this organization has a
 * connection for. Neither while the connections are not loaded.
 */
export function issueSources(connections: ReadonlyArray<{ connectorSlug: string }> | undefined): Record<CodeHostSlug, boolean> {
  return {
    github: Boolean(connections?.some((connection) => connection.connectorSlug === "github")),
    gitlab: Boolean(connections?.some((connection) => connection.connectorSlug === "gitlab")),
  };
}
