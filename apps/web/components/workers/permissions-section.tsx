import { Plus, X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { CheckboxField } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Segmented } from "@/components/ui/segmented";
import { brandName } from "@/lib/presentation";
import { KNOWN_OPENCODE_TOOLS, type ToolDecision, type ToolRule } from "@/lib/worker-profile-validation";

import { FormGroup } from "./shared";
import { ToolPaletteGroup } from "./tools-section";
import type { WorkerFormApi } from "./worker-form";

/** Web search and fetch for OpenCode. */
export function WebToolFields({ form }: { form: WorkerFormApi }) {
  const { values, set } = form;
  return (
    <div className="grid gap-2 sm:grid-cols-2">
      <CheckboxField
        title="Allow web search"
        description="Non-interactive. Needs a search provider."
        checked={values.allowWebSearch}
        onChange={(event) => set({ allowWebSearch: event.target.checked })}
      />
      <CheckboxField
        title="Allow web fetch"
        description="Fetch known URLs."
        checked={values.allowWebFetch}
        onChange={(event) => set({ allowWebFetch: event.target.checked })}
      />
    </div>
  );
}

/** glab and gh inside the worker workspace. */
export function CliToolFields({ form }: { form: WorkerFormApi }) {
  const { values, set } = form;
  return (
    <>
      <div className="grid gap-2 sm:grid-cols-2">
        <CheckboxField
          title="Allow glab"
          description="Uses GITLAB_TOKEN from a team GitLab connection."
          checked={values.allowGlab}
          onChange={(event) => set({ allowGlab: event.target.checked })}
        />
        <CheckboxField
          title="Allow gh"
          description="Uses GH_TOKEN from a team GitHub connection."
          checked={values.allowGh}
          onChange={(event) => set({ allowGh: event.target.checked })}
        />
      </div>
      {values.allowGlab || values.allowGh ? (
        <Callout tone="warning" title="The token is exposed to shell tools">
          Anything that runs in the worker workspace can read it.
        </Callout>
      ) : null}
    </>
  );
}

type Choice = ToolDecision | "default";

const CHOICES: ReadonlyArray<{ value: Choice; label: string }> = [
  { value: "default", label: "Default" },
  { value: "allow", label: "Allow" },
  { value: "ask", label: "Ask" },
  { value: "deny", label: "Deny" },
];
const DECISIONS = CHOICES.filter((choice) => choice.value !== "default") as ReadonlyArray<{
  value: ToolDecision;
  label: string;
}>;

/**
 * OpenCode's own per-tool permissions: one row per known tool, plus rows the user names
 * for any other tool. "Default" leaves a tool out, so OpenCode's own default applies.
 */
export function NativeToolFields({ form }: { form: WorkerFormApi }) {
  const { values, set, toolRowErrors } = form;
  const rules = values.toolRules;
  const decisionOf = (tool: string): Choice =>
    rules.find((rule) => !rule.custom && rule.tool === tool)?.decision ?? "default";

  function setKnown(tool: string, choice: Choice) {
    const rest = rules.filter((rule) => rule.custom || rule.tool !== tool);
    set({ toolRules: choice === "default" ? rest : [...rest, { tool, decision: choice }] });
  }
  function patchRule(index: number, patch: Partial<ToolRule>) {
    set({ toolRules: rules.map((rule, i) => (i === index ? { ...rule, ...patch } : rule)) });
  }

  // Custom rows keep their index in `rules`, so their errors line up.
  const custom = rules.map((rule, index) => ({ rule, index })).filter(({ rule }) => rule.custom);

  const anyKnownSet = rules.some((rule) => !rule.custom);

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <p className="max-w-[68ch] text-[13px] text-muted-foreground">
          Default leaves a tool to OpenCode&apos;s own setting. The stricter of a rule here and the agent&apos;s
          autonomy level wins, so these rules can only tighten it. Web fetch and search follow the switches
          above. Connector tools keep ORBIT&apos;s grants and approvals.
        </p>
        {anyKnownSet ? (
          <Button
            type="button"
            size="sm"
            variant="ghost"
            onClick={() => set({ toolRules: rules.filter((rule) => rule.custom) })}
          >
            Reset all to Default
          </Button>
        ) : null}
      </div>
      <ul className="divide-y rounded-lg border">
        {KNOWN_OPENCODE_TOOLS.map(({ tool, description }) => (
          <li key={tool} className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-3 py-2.5">
            <div className="min-w-0">
              <p className="font-mono text-[13px]">{tool}</p>
              <p className="text-[13px] text-muted-foreground">{description}</p>
            </div>
            <Segmented
              size="sm"
              label={`Permission for ${tool}`}
              value={decisionOf(tool)}
              onChange={(choice) => setKnown(tool, choice)}
              options={CHOICES}
            />
          </li>
        ))}
      </ul>

      {custom.length ? (
        <ul className="space-y-2">
          {custom.map(({ rule, index }) => {
            const error = toolRowErrors[index];
            return (
              <li key={index} className="space-y-1.5 rounded-lg border bg-card p-3">
                <div className="flex flex-wrap items-center gap-2">
                  <Input
                    id={`wp-tool-${index}`}
                    aria-label="Tool name"
                    aria-invalid={error ? true : undefined}
                    aria-describedby={error ? `wp-tool-${index}-error` : undefined}
                    className="min-w-0 flex-1 basis-40 font-mono text-base md:text-[13px]"
                    value={rule.tool}
                    placeholder="tool name"
                    spellCheck={false}
                    autoCapitalize="none"
                    onChange={(event) => patchRule(index, { tool: event.target.value })}
                  />
                  <Segmented
                    size="sm"
                    label={`Permission for ${rule.tool || "this tool"}`}
                    value={rule.decision}
                    onChange={(decision) => patchRule(index, { decision })}
                    options={DECISIONS}
                  />
                  <Button
                    type="button"
                    size="icon"
                    variant="ghost"
                    aria-label={`Remove the rule for ${rule.tool || "this tool"}`}
                    onClick={() => set({ toolRules: rules.filter((_, i) => i !== index) })}
                  >
                    <X />
                  </Button>
                </div>
                {error ? (
                  <p id={`wp-tool-${index}-error`} className="text-[13px] text-destructive" role="alert">
                    {error}
                  </p>
                ) : null}
              </li>
            );
          })}
        </ul>
      ) : null}

      <Button
        type="button"
        size="sm"
        variant="outline"
        onClick={() => {
          const index = rules.length;
          set({ toolRules: [...rules, { tool: "", decision: "ask", custom: true }] });
          // The new row's name is the next thing to type.
          window.requestAnimationFrame(() => document.getElementById(`wp-tool-${index}`)?.focus());
        }}
      >
        <Plus /> Another tool
      </Button>
    </div>
  );
}

export const WEB_TOOLS_GROUP = {
  title: "OpenCode web tools",
  description: "Off by default so headless OpenCode runs do not stop on an interactive web search request.",
};
export const CLI_TOOLS_GROUP = {
  title: "Command-line tools",
  description: "The image must contain the tool you allow.",
};

/** The permission groups. The OpenCode-only groups show for OpenCode profiles only. */
export function PermissionGroups({ form }: { form: WorkerFormApi }) {
  const opencode = form.values.harness === "opencode";
  return (
    <>
      {opencode ? (
        <FormGroup {...WEB_TOOLS_GROUP}>
          <WebToolFields form={form} />
        </FormGroup>
      ) : null}
      <FormGroup {...CLI_TOOLS_GROUP}>
        <CliToolFields form={form} />
      </FormGroup>
      <ToolPaletteGroup form={form} />
      {opencode ? (
        <FormGroup title="OpenCode tool permissions" description="Allow, ask or deny each of OpenCode's own tools.">
          <NativeToolFields form={form} />
        </FormGroup>
      ) : (
        <p className="border-t pt-4 text-[13px] text-muted-foreground">
          Web tools and per-tool permissions apply to OpenCode.{" "}
          {form.values.harness ? `${brandName(form.values.harness)} does not use them.` : "Choose a harness first."}
        </p>
      )}
    </>
  );
}
