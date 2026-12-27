"use client";

import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Section } from "@/components/ui/section";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { hasPermission } from "@/lib/access";
import { request } from "@/lib/http";
import { UNSEEN_PROVIDER } from "@/lib/presentation";
import { useMe, useProviders } from "@/lib/queries";
import {
  parseSelfLearningDraft,
  SELF_LEARNING_LIMITS,
  selfLearningDraft,
  type SelfLearningDraft,
  type SelfLearningErrors,
  type SelfLearningNumberField,
  type SelfLearningSettings,
} from "@/lib/self-learning-settings";
import { errorMessage } from "@orbit/api-client";

const key = ["settings", "self-learning"] as const;

const NUMBER_FIELDS: Array<{ field: SelfLearningNumberField; label: string; id: string }> = [
  { field: "minToolCalls", label: "Min tool calls", id: "sl-tools" },
  { field: "minTokens", label: "Min tokens", id: "sl-tokens" },
  { field: "maxProposalsPerDay", label: "Max proposals per day", id: "sl-max" },
  { field: "maxOutputTokens", label: "Max optimizer output tokens", id: "sl-output" },
];

export function SelfLearningSettingsSection() {
  const qc = useQueryClient();
  const me = useMe();
  // Reading needs settings:read (the page checks it); saving needs settings:write.
  const canManage = hasPermission(me.data?.permissions, "settings:write");
  const providers = useProviders();
  const query = useQuery({
    queryKey: key,
    queryFn: () => request<SelfLearningSettings>("/api/v1/settings/self-learning"),
  });
  const [draft, setDraft] = useState<SelfLearningDraft | null>(null);
  const [errors, setErrors] = useState<SelfLearningErrors>({});
  useEffect(() => {
    if (query.data) {
      setDraft(selfLearningDraft(query.data));
      setErrors({});
    }
  }, [query.data]);
  const save = useMutation({
    mutationFn: (next: SelfLearningSettings) =>
      request<SelfLearningSettings>("/api/v1/settings/self-learning", {
        method: "PUT",
        body: JSON.stringify({ settings: next }),
      }),
    onSuccess: (saved) => {
      qc.setQueryData(key, saved);
      toast.success("Self-learning settings saved");
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  if (!query.data) {
    if (query.isError) {
      return (
        <Callout tone="danger" title="Could not load self-learning settings">
          <p>{errorMessage(query.error)}</p>
          <Button type="button" variant="outline" size="sm" className="mt-3" onClick={() => void query.refetch()}>
            Try again
          </Button>
        </Callout>
      );
    }
    return <Skeleton className="h-52 rounded-xl" />;
  }
  if (!draft) return <Skeleton className="h-52 rounded-xl" />;

  const update = <K extends keyof SelfLearningDraft>(k: K, v: SelfLearningDraft[K]) =>
    setDraft((current) => (current ? { ...current, [k]: v } : current));
  const submit = () => {
    const parsed = parseSelfLearningDraft(draft);
    setErrors(parsed.errors ?? {});
    if (parsed.settings) save.mutate(parsed.settings);
  };
  const usable = (providers.data ?? []).filter((p) => p.enabled && p.kind !== "harness_managed");
  // Kept in the list, so the field never shows another choice than the stored one.
  const stored = providers.data?.find((p) => p.id === draft.providerId);
  return (
    <Section title="Configuration">
      <Card className="p-4 sm:p-5">
        {/* A disabled fieldset disables every control in it: a read-only view for settings:read. */}
        <fieldset disabled={!canManage} className="min-w-0 space-y-4">
          <div className="flex items-start justify-between gap-4">
            <div>
              <div className="text-sm font-medium">Enable self-learning</div>
              <p className="text-xs text-muted-foreground">
                Applied proposals create a new immutable version through the normal change-review lifecycle.
              </p>
            </div>
            <Switch
              checked={draft.enabled}
              onCheckedChange={(checked) => update("enabled", checked)}
              aria-label="Enable self-learning"
            />
          </div>
          <div className="grid gap-4 sm:grid-cols-2">
            <Field
              label="Mode"
              htmlFor="sl-mode"
              hint={
                draft.mode === "auto_apply_instructions"
                  ? "Only while change review is off; otherwise proposals wait for a person. Needs an Owner to turn on."
                  : undefined
              }
            >
              <Select
                id="sl-mode"
                value={draft.mode}
                onChange={(e) => update("mode", e.target.value as SelfLearningDraft["mode"])}
              >
                <option value="propose">Propose for review</option>
                <option value="auto_apply_instructions">Auto-apply instructions only</option>
              </Select>
            </Field>
            <Field label="Eligible resources" htmlFor="sl-resources">
              <Select
                id="sl-resources"
                value={draft.resources.includes("skill") ? "both" : "agent"}
                onChange={(e) => update("resources", e.target.value === "both" ? ["agent", "skill"] : ["agent"])}
              >
                <option value="both">Agents and skills</option>
                <option value="agent">Agents only</option>
              </Select>
            </Field>
            <Field label="Optional analysis provider" htmlFor="sl-provider">
              <Select
                id="sl-provider"
                value={draft.providerId ?? ""}
                onChange={(e) => update("providerId", e.target.value || null)}
              >
                <option value="">Deterministic heuristics only</option>
                {draft.providerId && !usable.some((p) => p.id === draft.providerId) ? (
                  <option value={draft.providerId}>
                    {stored
                      ? `${stored.name} (${stored.enabled ? "cannot be used here" : "disabled"})`
                      : providers.isSuccess
                        ? UNSEEN_PROVIDER
                        : "The stored provider"}
                  </option>
                ) : null}
                {usable.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </Select>
            </Field>
            <Field
              label="Model"
              htmlFor="sl-model"
              optional={!draft.providerId}
              hint={draft.providerId ? "The provider is only called with a model." : undefined}
              error={errors.model}
            >
              <Input id="sl-model" value={draft.model ?? ""} onChange={(e) => update("model", e.target.value || null)} />
            </Field>
            {NUMBER_FIELDS.map(({ field, label, id }) => (
              <Field key={field} label={label} htmlFor={id} error={errors[field]}>
                <Input
                  id={id}
                  type="number"
                  inputMode="numeric"
                  min={SELF_LEARNING_LIMITS[field].min}
                  max={SELF_LEARNING_LIMITS[field].max}
                  value={draft[field]}
                  onChange={(e) => update(field, e.target.value)}
                />
              </Field>
            ))}
          </div>
        </fieldset>
        <div className="mt-4">
          {canManage ? (
            <Button type="button" loading={save.isPending} onClick={submit}>
              Save self-learning
            </Button>
          ) : (
            <p className="text-[13px] text-muted-foreground">
              Your role can view these settings but not change them. Ask an Owner.
            </p>
          )}
        </div>
      </Card>
    </Section>
  );
}
