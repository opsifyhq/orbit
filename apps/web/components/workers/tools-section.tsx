import { Badge } from "@/components/ui/badge";
import { Callout } from "@/components/ui/callout";
import { CheckboxField } from "@/components/ui/checkbox";
import { Skeleton } from "@/components/ui/skeleton";
import { useAllAgents, useSkills, useWorkerToolCatalog } from "@/lib/queries";
import {
  CORE_IMAGE_TOOLS,
  joinTools,
  profileToolGaps,
  selectedInfrastructure,
  toggleTool,
  toolLocked,
} from "@/lib/worker-tools";

import { FormGroup } from "./shared";
import type { WorkerFormApi } from "./worker-form";

/** Tools the OpenCode and Pi images always have; listed so nobody adds them twice. */
const CORE_TOOLS = joinTools(CORE_IMAGE_TOOLS);

/**
 * Tools that skills on this profile, or the agents it is limited to, require but the
 * profile does not provide. Runs that need them stay queued on this worker (ADR 0018).
 */
export function ToolRequirementGaps({ form }: { form: WorkerFormApi }) {
  const { values } = form;
  const skills = useSkills();
  const agents = useAllAgents({ status: "current" });
  const selectedAgents =
    values.agentScope === "selected"
      ? (agents.data?.items ?? []).filter((agent) => values.agentIds.includes(agent.id))
      : [];
  const { gaps, imageKnown } = profileToolGaps({
    harness: values.harness,
    image: values.image,
    tools: values.tools,
    skills: skills.data ?? [],
    skillSlugs: values.skillSlugs,
    agents: selectedAgents,
  });
  if (!gaps.length) return null;
  return (
    <Callout
      tone="warning"
      title={imageKnown ? "Some required tools are missing" : "Check that the image has these tools"}
    >
      <p>
        {imageKnown
          ? "This worker will not take runs that need them. Add them below, or use an image that has them."
          : "This profile uses its own image, so ORBIT cannot tell which tools it has until a worker reports them. Runs that need a tool the worker does not report stay queued."}
      </p>
      <ul className="mt-2 space-y-1">
        {gaps.map((gap) => (
          <li key={gap.tool}>
            <span className="font-mono text-xs">{gap.tool}</span>
            <span className="text-muted-foreground">: needed by {gap.neededBy.join(", ")}</span>
          </li>
        ))}
      </ul>
    </Callout>
  );
}

/**
 * Pinned command-line tools the launcher copies into the worker (ADR 0018). A tool the
 * installation does not allow is shown but cannot be added.
 */
export function ToolPaletteFields({ form }: { form: WorkerFormApi }) {
  const { values, set } = form;
  const catalog = useWorkerToolCatalog();
  if (catalog.isPending) return <Skeleton className="h-24 w-full" />;
  if (catalog.isError) {
    return (
      <Callout tone="danger" title="The tool catalog did not load">
        {catalog.error.message}
      </Callout>
    );
  }
  const tools = catalog.data;
  const infrastructure = selectedInfrastructure(tools, values.tools);
  const credentials =
    values.envMappings.length > 0 || values.envMappingIds.length > 0 || values.allowGh || values.allowGlab;

  return (
    <div className="space-y-3">
      <ToolRequirementGaps form={form} />
      <div className="grid gap-2 sm:grid-cols-2">
        {tools.map((tool) => {
          const locked = toolLocked(tool, values.tools);
          return (
            <CheckboxField
              key={tool.slug}
              checked={values.tools.includes(tool.slug)}
              disabled={locked}
              onChange={(event) => set({ tools: toggleTool(tools, values.tools, tool.slug, event.target.checked) })}
              title={
                <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
                  <span>{tool.name}</span>
                  <span className="font-mono text-xs font-normal text-muted-foreground">{tool.version}</span>
                  {tool.risk === "infrastructure" ? <Badge variant="warning">Infrastructure</Badge> : null}
                </span>
              }
              description={
                locked
                  ? `${tool.description} Not allowed on this installation.`
                  : tool.description
              }
            />
          );
        })}
      </div>
      {infrastructure.length ? (
        <Callout
          tone="warning"
          title={credentials ? "These tools act with the worker's credentials" : "Infrastructure tools act with any credential the worker gets"}
        >
          <p>
            {infrastructure.map((tool) => tool.name).join(", ")} can change clusters or cloud resources outside
            ORBIT&apos;s connector approvals. For governed cluster actions, use the Kubernetes connector. To require
            approval for destructive commands, add a tool policy rule with a command pattern:
          </p>
          <ul className="mt-2 space-y-1">
            {infrastructure
              .filter((tool) => tool.suggestedApprovalRegex)
              .map((tool) => (
                <li key={tool.slug} className="break-all font-mono text-xs">
                  {tool.suggestedApprovalRegex}
                </li>
              ))}
          </ul>
        </Callout>
      ) : null}
      <p className="text-[13px] text-muted-foreground">
        Launched workers get these from the tools image, read-only at /opt/orbit/bin. The OpenCode and Pi images
        already include {CORE_TOOLS}. Workers you start yourself need the tools in their own image.
      </p>
    </div>
  );
}

export const TOOL_PALETTE_GROUP = {
  title: "Extra command-line tools",
  description: "Pinned, checksum-verified tools added to the worker at launch.",
};

export function ToolPaletteGroup({ form }: { form: WorkerFormApi }) {
  return (
    <FormGroup {...TOOL_PALETTE_GROUP}>
      <ToolPaletteFields form={form} />
    </FormGroup>
  );
}
