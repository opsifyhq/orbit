/**
 * Whether an agent team works on code (#950 U3). There is no stored field for it: a team
 * that has a repository, a base branch or a work source saved is a code team, and Team
 * Studio then shows "Repository and work". Any other team is not asked about repositories.
 *
 * Kept free of React and of the `@/` alias so plain `node --test` tests can import it.
 */
export function teamWorksOnCode(team: {
  repository?: string | null;
  branch?: string | null;
  repositories?: readonly unknown[] | null;
  workSource?: unknown;
}): boolean {
  return Boolean(
    team.repository?.trim() || team.branch?.trim() || team.repositories?.length || team.workSource,
  );
}

export type TeamModeWords = { title: string; description: string; technical: string };

/**
 * How a team's agents work together, said plainly. The stored value and its technical
 * name do not change; the technical name is shown as secondary text.
 */
export const TEAM_MODE_WORDS: Readonly<Record<"native" | "pipeline" | "workflow", TeamModeWords>> = {
  native: {
    title: "One lead with helpers",
    description: "The first agent does the work and hands parts of it to the others. It all happens in one execution.",
    technical: "Native subagents, on OpenCode only",
  },
  pipeline: {
    title: "One after another",
    description: "Each agent takes its turn and gets the result of the one before. Each turn is its own execution.",
    technical: "Pipeline",
  },
  workflow: {
    title: "Steps you draw",
    description: "Steps joined by lines. Choose what happens after a result, run steps side by side and repeat until the work is right.",
    technical: "Workflow",
  },
};
