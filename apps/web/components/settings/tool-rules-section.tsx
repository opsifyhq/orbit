"use client";

import { useState } from "react";
import Link from "next/link";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Plus, ShieldCheck } from "lucide-react";
import { toast } from "sonner";

import { LearnMore, ListSkeleton } from "@/components/settings/shared";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { EmptyState } from "@/components/ui/empty-state";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { Section } from "@/components/ui/section";
import { Select } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { hasPermission } from "@/lib/access";
import { api } from "@/lib/api";
import { request } from "@/lib/http";
import { queryKeys, unwrap, useMe, useToolPolicies } from "@/lib/queries";
import {
  EMPTY_TOOL_RULE,
  TOOL_RULE_ACTIONS,
  toolRuleActionLabel,
  toolRuleBody,
  toolRuleInWords,
  toolRuleWarning,
  type ToolRuleAction,
  type ToolRuleForm,
} from "@/lib/tool-rules";
import { errorMessage } from "@orbit/api-client";

/**
 * The tool policy rules of the installation (#19): see them, add one, switch one off,
 * delete one. Reading needs `settings:read`, changing `settings:write`. Rules for one agent
 * are listed here and created through the API or an import.
 */
export function ToolRulesSection() {
  const me = useMe();
  const canWrite = hasPermission(me.data?.permissions, "settings:write");
  const rules = useToolPolicies();
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const [form, setForm] = useState<ToolRuleForm | null>(null);
  const [nameError, setNameError] = useState<string | null>(null);
  const refresh = () => void queryClient.invalidateQueries({ queryKey: queryKeys.toolPolicies });

  const create = useMutation({
    mutationFn: async (body: ReturnType<typeof toolRuleBody>) =>
      unwrap(await api.POST("/api/v1/tool-policies", { body })),
    onSuccess: () => {
      toast.success("Rule added");
      setForm(null);
      refresh();
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  const setEnabled = useMutation({
    mutationFn: ({ id, enabled }: { id: string; enabled: boolean }) =>
      request(`/api/v1/tool-policies/${id}`, { method: "PATCH", body: JSON.stringify({ enabled }) }),
    onSuccess: refresh,
    onError: (error) => toast.error(errorMessage(error)),
  });
  const remove = useMutation({
    mutationFn: (id: string) => request(`/api/v1/tool-policies/${id}`, { method: "DELETE" }),
    onSuccess: () => {
      toast.success("Rule deleted");
      refresh();
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  async function deleteRule(id: string, name: string) {
    const ok = await confirm({
      title: `Delete the rule ${name}?`,
      description: "Tool calls it covered follow the autonomy level again. This cannot be undone.",
      confirmLabel: "Delete rule",
      destructive: true,
    });
    if (ok) remove.mutate(id);
  }

  const set = (patch: Partial<ToolRuleForm>) => setForm((current) => (current ? { ...current, ...patch } : current));
  const warning = form ? toolRuleWarning(form) : null;
  const newRuleButton = canWrite ? (
    <Button
      onClick={() => {
        setNameError(null);
        setForm(EMPTY_TOOL_RULE);
      }}
    >
      <Plus /> New rule
    </Button>
  ) : null;

  return (
    <>
      <Section
        title="Rules"
        count={rules.data?.length}
        description={
          <>
            Every rule is checked for every tool call. The strictest answer wins: refuse, then ask for approval,
            then allow. <LearnMore doc="guide/tool-policies" />
          </>
        }
        actions={newRuleButton}
      >
        <StaleNotice what="This list" query={rules} />
        {rules.isLoading ? (
          <ListSkeleton rows={2} />
        ) : rules.isLoadingError ? (
          <LoadError title="Tool policies could not be loaded" query={rules} />
        ) : rules.data?.length ? (
          <Card className="overflow-hidden">
            {rules.data.map((rule) => (
              <div
                key={rule.id}
                className="flex flex-col gap-3 border-b px-4 py-3.5 last:border-b-0 sm:flex-row sm:items-center sm:justify-between sm:px-5"
              >
                <div className="min-w-0 space-y-0.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <p className="break-words text-sm font-medium">{rule.name}</p>
                    <Badge variant={rule.action === "deny" ? "destructive" : "secondary"}>
                      {toolRuleActionLabel(rule.action)}
                    </Badge>
                    {rule.enabled ? null : <Badge variant="outline">Switched off</Badge>}
                    {rule.agentId ? (
                      <Link href={`/agents/${rule.agentId}`} className="text-xs underline underline-offset-2">
                        One agent only
                      </Link>
                    ) : null}
                  </div>
                  <p className="break-all text-[13px] text-muted-foreground">{toolRuleInWords(rule.matcher)}</p>
                  {rule.reason ? <p className="break-words text-[13px] text-muted-foreground">{rule.reason}</p> : null}
                </div>
                {canWrite && rule.canManage ? (
                  <div className="flex shrink-0 items-center gap-3">
                    <Switch
                      checked={rule.enabled}
                      aria-label={`${rule.name}: in effect`}
                      disabled={setEnabled.isPending}
                      onCheckedChange={(enabled) => setEnabled.mutate({ id: rule.id, enabled })}
                    />
                    <Button
                      size="sm"
                      variant="ghost"
                      className="text-destructive hover:text-destructive"
                      onClick={() => void deleteRule(rule.id, rule.name)}
                      loading={remove.isPending && remove.variables === rule.id}
                    >
                      Delete
                    </Button>
                  </div>
                ) : null}
              </div>
            ))}
          </Card>
        ) : (
          <EmptyState
            icon={<ShieldCheck />}
            title="No rules yet"
            description={
              canWrite
                ? "Without rules, the autonomy level of each agent decides what waits for approval. Add a rule to always ask before a command such as git push, or to refuse it."
                : "Without rules, the autonomy level of each agent decides what waits for approval. Your role cannot add rules."
            }
            action={newRuleButton}
          />
        )}
      </Section>

      <Dialog open={form !== null} onOpenChange={(open) => (open ? null : setForm(null))}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>New rule</DialogTitle>
            <DialogDescription>
              The rule applies to every agent. A tool call must meet every condition you fill in.
            </DialogDescription>
          </DialogHeader>
          {form ? (
            <form
              className="space-y-4"
              noValidate
              onSubmit={(event) => {
                event.preventDefault();
                if (!form.name.trim()) {
                  setNameError("Give the rule a name, so an approver knows why a call waits.");
                  document.getElementById("rule-name")?.focus();
                  return;
                }
                if (!create.isPending) create.mutate(toolRuleBody(form));
              }}
            >
              <Field label="Name" htmlFor="rule-name" error={nameError ?? undefined}>
                <Input
                  id="rule-name"
                  value={form.name}
                  placeholder="For example: Ask before git push"
                  required
                  autoComplete="off"
                  autoFocus
                  aria-invalid={nameError ? true : undefined}
                  onChange={(event) => {
                    set({ name: event.target.value });
                    if (nameError) setNameError(null);
                  }}
                />
              </Field>
              <Field
                label="What happens"
                htmlFor="rule-action"
                hint={TOOL_RULE_ACTIONS.find((item) => item.value === form.action)?.hint}
              >
                <Select
                  id="rule-action"
                  value={form.action}
                  onChange={(event) => set({ action: event.target.value as ToolRuleAction })}
                >
                  {TOOL_RULE_ACTIONS.map((item) => (
                    <option key={item.value} value={item.value}>
                      {item.label}
                    </option>
                  ))}
                </Select>
              </Field>
              <Field
                label="Tool"
                htmlFor="rule-tool"
                hint="The tool's name; * matches any text. The harness's shell is bash; connector tools look like github_*."
              >
                <Input
                  id="rule-tool"
                  value={form.tool}
                  placeholder="bash"
                  autoComplete="off"
                  onChange={(event) => set({ tool: event.target.value })}
                />
              </Field>
              <Field
                label="Command"
                htmlFor="rule-command"
                hint="A regular expression for shell commands. It is a filter, not a sandbox: a command can be written in ways it does not match."
              >
                <Input
                  id="rule-command"
                  value={form.commandRegex}
                  placeholder="^git push"
                  autoComplete="off"
                  className="font-mono"
                  onChange={(event) => set({ commandRegex: event.target.value })}
                />
              </Field>
              <Field label="Path" htmlFor="rule-path" hint="Files and folders the call names; ** matches any depth.">
                <Input
                  id="rule-path"
                  value={form.pathGlob}
                  placeholder="secrets/**"
                  autoComplete="off"
                  className="font-mono"
                  onChange={(event) => set({ pathGlob: event.target.value })}
                />
              </Field>
              <Field label="What the call does" htmlFor="rule-effect">
                <Select id="rule-effect" value={form.effect} onChange={(event) => set({ effect: event.target.value })}>
                  <option value="">Anything</option>
                  <option value="read">Only reads</option>
                  <option value="write">Changes something</option>
                  <option value="external_side_effect">Publishes or sends something</option>
                </Select>
              </Field>
              <div className="grid gap-4 sm:grid-cols-2">
                <Field label="Capability" htmlFor="rule-capability" hint="Connector tools only, for example issues.*">
                  <Input
                    id="rule-capability"
                    value={form.capability}
                    autoComplete="off"
                    onChange={(event) => set({ capability: event.target.value })}
                  />
                </Field>
                <Field label="Connection" htmlFor="rule-connection" hint="Connector tools only: the connection's name.">
                  <Input
                    id="rule-connection"
                    value={form.connection}
                    autoComplete="off"
                    onChange={(event) => set({ connection: event.target.value })}
                  />
                </Field>
              </div>
              <Field label="Reason" htmlFor="rule-reason" hint="Shown to the approver and to the agent. Optional.">
                <Input
                  id="rule-reason"
                  value={form.reason}
                  autoComplete="off"
                  onChange={(event) => set({ reason: event.target.value })}
                />
              </Field>
              {warning ? (
                <p role="status" className="text-[13px] text-warning">
                  {warning}
                </p>
              ) : null}
              <DialogFooter>
                <Button type="button" variant="outline" onClick={() => setForm(null)}>
                  Cancel
                </Button>
                <Button type="submit" loading={create.isPending}>
                  Add rule
                </Button>
              </DialogFooter>
            </form>
          ) : null}
        </DialogContent>
      </Dialog>
    </>
  );
}
