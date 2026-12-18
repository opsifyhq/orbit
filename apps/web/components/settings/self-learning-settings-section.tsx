"use client";

import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Section } from "@/components/ui/section";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { request } from "@/lib/http";
import { useProviders } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";

type Settings = {
  enabled: boolean; mode: "propose" | "auto_apply_instructions"; resources: string[];
  minToolCalls: number; minTokens: number; maxProposalsPerDay: number;
  providerId: string | null; model: string | null; timeoutSeconds: number; maxOutputTokens: number;
};
const key = ["settings", "self-learning"] as const;

export function SelfLearningSettingsSection() {
  const qc = useQueryClient();
  const providers = useProviders();
  const query = useQuery({ queryKey: key, queryFn: () => request<Settings>("/api/v1/settings/self-learning") });
  const [draft, setDraft] = useState<Settings | null>(null);
  useEffect(() => { if (query.data) setDraft(query.data); }, [query.data]);
  const save = useMutation({
    mutationFn: (next: Settings) => request<Settings>("/api/v1/settings/self-learning", { method: "PUT", body: JSON.stringify({ settings: next }) }),
    onSuccess: (saved) => { qc.setQueryData(key, saved); toast.success("Self-learning settings saved"); },
    onError: (error) => toast.error(errorMessage(error)),
  });
  if (query.isLoading || !draft) return <Skeleton className="h-52 rounded-xl" />;
  if (query.isError) return null;
  const update = <K extends keyof Settings>(k: K, v: Settings[K]) => setDraft((current) => current ? { ...current, [k]: v } : current);
  const usable = (providers.data ?? []).filter((p) => p.enabled && p.kind !== "harness_managed");
  return (
    <Section title="Self-learning" description="Analyze completed runs for repeated or failed tool calls and generate instruction-only improvement proposals. Disabled by default; never grants tools, connectors, autonomy or approvals.">
      <Card className="space-y-4 p-4 sm:p-5">
        <div className="flex items-start justify-between gap-4">
          <div><div className="text-sm font-medium">Enable self-learning</div><p className="text-xs text-muted-foreground">Applied proposals create a new immutable version through the normal change-review lifecycle.</p></div>
          <Switch checked={draft.enabled} onCheckedChange={(checked) => update("enabled", checked)} aria-label="Enable self-learning" />
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
          <Field label="Mode" htmlFor="sl-mode"><Select id="sl-mode" value={draft.mode} onChange={(e) => update("mode", e.target.value as Settings["mode"])}><option value="propose">Propose for review</option><option value="auto_apply_instructions">Auto-apply instructions only</option></Select></Field>
          <Field label="Eligible resources" htmlFor="sl-resources"><Select id="sl-resources" value={draft.resources.includes("skill") ? "both" : "agent"} onChange={(e) => update("resources", e.target.value === "both" ? ["agent", "skill"] : ["agent"])}><option value="both">Agents and skills</option><option value="agent">Agents only</option></Select></Field>
          <Field label="Optional analysis provider" htmlFor="sl-provider"><Select id="sl-provider" value={draft.providerId ?? ""} onChange={(e) => update("providerId", e.target.value || null)}><option value="">Deterministic heuristics only</option>{usable.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}</Select></Field>
          <Field label="Model" htmlFor="sl-model" optional><Input id="sl-model" value={draft.model ?? ""} onChange={(e) => update("model", e.target.value || null)} /></Field>
          <Field label="Min tool calls" htmlFor="sl-tools"><Input id="sl-tools" type="number" min={1} value={draft.minToolCalls} onChange={(e) => update("minToolCalls", Number(e.target.value))} /></Field>
          <Field label="Min tokens" htmlFor="sl-tokens"><Input id="sl-tokens" type="number" min={1} value={draft.minTokens} onChange={(e) => update("minTokens", Number(e.target.value))} /></Field>
          <Field label="Max proposals per day" htmlFor="sl-max"><Input id="sl-max" type="number" min={1} value={draft.maxProposalsPerDay} onChange={(e) => update("maxProposalsPerDay", Number(e.target.value))} /></Field>
          <Field label="Max optimizer output tokens" htmlFor="sl-output"><Input id="sl-output" type="number" min={1} max={4096} value={draft.maxOutputTokens} onChange={(e) => update("maxOutputTokens", Number(e.target.value))} /></Field>
        </div>
        <Button type="button" loading={save.isPending} onClick={() => save.mutate(draft)}>Save self-learning</Button>
      </Card>
    </Section>
  );
}
