import { ChoiceCard } from "@/components/ui/choice-card";

import { SkillPicker } from "@/components/skill-picker";

import type { WorkerFormApi } from "./worker-form";

type Named = { id: string; name: string; description?: string | null };

const AGENT_NOUN = { one: "agent", many: "agents" };

function FieldError({ id, message }: { id: string; message?: string }) {
  return message ? (
    <p id={id} className="text-[13px] text-destructive" role="alert">
      {message}
    </p>
  ) : null;
}

/** Which agents the worker may claim. */
export function AgentScopeFields({ form, agents }: { form: WorkerFormApi; agents: Named[] }) {
  const { values, set } = form;
  return (
    <>
      <div
        role="radiogroup"
        aria-label="Agent scope"
        aria-invalid={form.errors.agents ? true : undefined}
        aria-describedby={form.errors.agents ? "wp-agents-error" : undefined}
        className="grid gap-2 sm:grid-cols-2"
      >
        <ChoiceCard
          selected={values.agentScope === "all"}
          onSelect={() => set({ agentScope: "all" })}
          title="All agents"
          description="Agents created later are included automatically."
        />
        <ChoiceCard
          selected={values.agentScope === "selected"}
          onSelect={() => set({ agentScope: "selected" })}
          title="Selected agents"
          description="Only the agents you pick."
        />
      </div>
      {values.agentScope === "selected" ? (
        <SkillPicker
          noun={AGENT_NOUN}
          skills={agents.map((agent) => ({ slug: agent.id, name: agent.name, description: agent.description }))}
          value={values.agentIds}
          onChange={(agentIds) => set({ agentIds })}
          empty="There are no agents to select yet."
        />
      ) : null}
      <FieldError id="wp-agents-error" message={form.errors.agents} />
    </>
  );
}

/** Shared skills the worker prepares at startup. */
export function SkillFields({
  form,
  skills,
}: {
  form: WorkerFormApi;
  skills: Array<{ slug: string; name: string; description?: string | null }>;
}) {
  return (
    <>
      <SkillPicker
        skills={skills}
        value={form.values.skillSlugs}
        onChange={(skillSlugs) => form.set({ skillSlugs })}
        empty="There are no skills to select yet."
      />
      <FieldError id="wp-skills-error" message={form.errors.skills} />
    </>
  );
}
