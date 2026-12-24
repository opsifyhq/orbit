import { Badge } from "@/components/ui/badge";
import { Callout } from "@/components/ui/callout";
import { CheckboxField } from "@/components/ui/checkbox";
import { Skeleton } from "@/components/ui/skeleton";
import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { errorMessage } from "@orbit/api-client";
import {
  createSuggestedRules,
  queryKeys,
  useAllAgents,
  useMe,
  useSkills,
  useToolPolicies,
  useWorkerToolCatalog,
} from "@/lib/queries";
import {
  CORE_IMAGE_TOOLS,
  SHELL_POLICY_TOOL,
  joinTools,
  missingApprovalRules,
  profileToolGaps,
  selectedInfrastructure,
  toggleTool,
  toolLocked,
  type CatalogTool,
} from "@/lib/worker-tools";

import { FormGroup } from "./shared";
import type { WorkerFormApi } from "./worker-form";
import { hasPermission } from "@/lib/access";

/** Tools the OpenCode and Pi images always have; listed so nobody adds them twice. */
const CORE_TOOLS = joinTools(CORE_IMAGE_TOOLS);

/**
 * Tools that skills of the agents this profile is limited to require but the profile does
 * not provide. Runs that need them stay queued on this worker (ADR 0018).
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
          : "This setup uses its own image, so ORBIT cannot tell which tools it has until a worker reports them. Runs that need a tool the worker does not report stay queued."}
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
            {joinTools(infrastructure.map((tool) => tool.name))} can change clusters or cloud resources outside
            ORBIT&apos;s connector approvals. For governed cluster actions, use the Kubernetes connector.
          </p>
          <ApprovalRules catalog={tools} selected={values.tools} />
        </Callout>
      ) : null}
      <p className="text-[13px] text-muted-foreground">
        Launched workers get these from the tools image, read-only at /opt/orbit/bin. The OpenCode, Pi and
        Claude Code images already include {CORE_TOOLS}. Workers you start yourself need the tools in their own image.
      </p>
    </div>
  );
}

/**
 * Offers the catalog's suggested approval rules for the selected infrastructure tools
 * (ADR 0018, section 5): org-wide `require_approval` rules on shell commands that change
 * resources. Needs settings:write; others see the patterns to pass on.
 */
function ApprovalRules({ catalog, selected }: { catalog: CatalogTool[]; selected: string[] }) {
  const queryClient = useQueryClient();
  const me = useMe();
  const canRead = hasPermission(me.data?.permissions, "settings:read");
  const canWrite = hasPermission(me.data?.permissions, "settings:write");
  const policies = useToolPolicies(canRead);
  const [adding, setAdding] = useState(false);
  const suggested = selectedInfrastructure(catalog, selected).filter((tool) => tool.suggestedApprovalRegex);
  if (!suggested.length) return null;
  if (!canRead || !canWrite || policies.isError) {
    return (
      <div className="mt-2 space-y-1">
        <p>
          To require approval for commands that change resources, ask someone with settings access to add a tool
          policy rule (tool <code className="font-mono text-xs">{SHELL_POLICY_TOOL}</code>, action require approval)
          for each pattern:
        </p>
        <ul className="space-y-1">
          {suggested.map((tool) => (
            <li key={tool.slug} className="break-all font-mono text-xs">
              {tool.suggestedApprovalRegex}
            </li>
          ))}
        </ul>
      </div>
    );
  }
  if (policies.isPending) return <Skeleton className="mt-2 h-8 w-48" />;
  const missing = missingApprovalRules(catalog, selected, policies.data);
  const inPlace = suggested.filter((tool) => !missing.some((rule) => rule.slug === tool.slug));
  async function add() {
    setAdding(true);
    try {
      const created = await createSuggestedRules(missing);
      toast.success(`Approval ${created.length === 1 ? "rule" : "rules"} added for ${joinTools(created)}`);
    } catch (error) {
      toast.error(errorMessage(error));
    } finally {
      await queryClient.invalidateQueries({ queryKey: queryKeys.toolPolicies });
      setAdding(false);
    }
  }
  return (
    <div className="mt-2 space-y-2">
      {inPlace.length ? (
        <p>
          {joinTools(inPlace.map((tool) => tool.name))} commands that change resources already need approval.
        </p>
      ) : null}
      {missing.length ? (
        <>
          <p>
            Require approval for {joinTools(missing.map((rule) => rule.name))} commands that change resources? This
            adds {missing.length === 1 ? "an approval rule" : `${missing.length} approval rules`} for every agent in the
            organization; reading stays unattended.
          </p>
          <Button type="button" size="sm" variant="outline" loading={adding} onClick={() => void add()}>
            Add approval {missing.length === 1 ? "rule" : "rules"}
          </Button>
        </>
      ) : null}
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
