import Link from "next/link";

import { Badge } from "@/components/ui/badge";
import type { TeamModel } from "@/lib/teams";
import type { AgentSummary, AgentTeam } from "@/lib/types";
import { mayChange } from "@/lib/presentation";
import { cn } from "@/lib/utils";

export type TeamMode = "pipeline" | "native" | "workflow";

export const MODE_LABEL: Record<TeamMode, string> = {
  native: "One lead with helpers",
  pipeline: "One after another",
  workflow: "Steps you draw",
};

export const MODE_HINT: Record<TeamMode, string> = {
  native: "The first agent does the work and hands parts of it to the others, in one execution. OpenCode only (native subagents).",
  pipeline: "Each agent takes its turn and gets the result of the one before. Each turn is its own execution (pipeline).",
  workflow: "Steps joined by lines. Choose what happens after a result, run steps side by side and repeat until the work is right (workflow).",
};

export function teamMode(team: AgentTeam): TeamMode {
  return team.definition.mode ?? "pipeline";
}

/** "provider/model", "model" or null. */
export function modelLabel(model?: TeamModel | null): string | null {
  if (!model?.model) return null;
  return model.provider ? `${model.provider}/${model.model}` : model.model;
}

/** Look up agents by id, falling back to a short id when the agent is not visible. */
export function agentLookup(agents: AgentSummary[]) {
  const map = new Map(agents.map((agent) => [agent.id, agent]));
  return (id: string) => {
    const agent = map.get(id);
    return {
      id,
      name: agent?.name ?? id.slice(0, 8),
      harness: agent?.harness ?? null,
      known: Boolean(agent),
      /** What it may change as a step of `team`: a fixed team level goes before its own. */
      changes: (team: AgentTeam) => {
        const autonomy = team.definition.autonomy;
        return mayChange(agent?.writeEffects ?? [], autonomy?.mode === "fixed" ? autonomy.level : agent?.autonomyLevel);
      },
    };
  };
}

/** The position of an agent in the team. */
export function StepNumber({ n, className }: { n: number; className?: string }) {
  return (
    <span
      aria-hidden
      className={cn(
        "tabular flex h-6 w-6 shrink-0 items-center justify-center rounded-full border bg-subtle text-xs font-medium text-muted-foreground",
        className,
      )}
    >
      {n}
    </span>
  );
}

/** The ordered agent list on the team page. */
export function AgentSteps({
  team,
  agent,
}: {
  team: AgentTeam;
  agent: ReturnType<typeof agentLookup>;
}) {
  const steps = team.definition.steps ?? [];
  const mode = teamMode(team);
  if (!steps.length) {
    return <p className="text-sm text-muted-foreground">No agents yet. Edit the team to add some.</p>;
  }
  return (
    <ol className="relative space-y-3">
      {steps.map((step, index) => {
        const info = agent(step.agentId);
        const model = modelLabel(step.model);
        return (
          <li key={`${step.agentId}-${index}`} className="flex items-start gap-3">
            <StepNumber n={index + 1} className="mt-px" />
            <div className="min-w-0 flex-1">
              <p className="flex flex-wrap items-center gap-x-2 gap-y-1">
                {info.known ? (
                  <Link href={`/agents/${info.id}`} className="min-w-0 truncate text-sm font-medium hover:text-primary hover:underline">
                    {info.name}
                  </Link>
                ) : (
                  <span className="min-w-0 truncate text-sm font-medium">{info.name}</span>
                )}
                {index === 0 ? <Badge>Primary</Badge> : mode === "native" ? <Badge variant="secondary">Subagent</Badge> : null}
                {info.changes(team).map((change) => (
                  <Badge key={change} variant="warning">
                    {change}
                  </Badge>
                ))}
              </p>
              <p className="mt-0.5 flex flex-wrap items-center gap-x-3 gap-y-0.5 text-xs text-muted-foreground">
                {info.harness ? <span className="font-mono">{info.harness}</span> : <span>Harness per run</span>}
                {model ? <span className="font-mono">model {model}</span> : null}
                {index > 0 && mode === "pipeline" ? <span>Receives step {index}&apos;s output</span> : null}
              </p>
            </div>
          </li>
        );
      })}
    </ol>
  );
}
