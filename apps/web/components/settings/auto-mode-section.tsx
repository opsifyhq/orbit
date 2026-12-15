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
import { request } from "@/lib/http";
import { useProviders } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";

type AutoModeSettings = {
  enabled: boolean;
  protocol: "openai_compatible" | "system_one";
  providerId: string | null;
  model: string | null;
  timeoutSeconds: number;
  maxOutputTokens: number;
  fallback: "ask" | "deny";
  maxCallsPerExecution: number;
  maxTokensPerExecution: number;
};

const autoModeQueryKey = ["settings", "auto-mode"] as const;

export function AutoModeSection() {
  const queryClient = useQueryClient();
  const providers = useProviders();
  const settings = useQuery({
    queryKey: autoModeQueryKey,
    queryFn: () => request<AutoModeSettings>("/api/v1/settings/auto-mode"),
  });
  const save = useMutation({
    mutationFn: (edited: AutoModeSettings) =>
      request<AutoModeSettings>("/api/v1/settings/auto-mode", {
        method: "PUT",
        body: JSON.stringify({ settings: edited }),
      }),
    onSuccess: (saved) => {
      queryClient.setQueryData(autoModeQueryKey, saved);
      toast.success("Auto mode settings saved");
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  if (settings.isLoading) return <Skeleton className="h-64 rounded-xl" />;
  if (settings.isError) {
    return (
      <Callout tone="danger" title="Could not load auto mode settings">
        <p>{errorMessage(settings.error)}</p>
        <Button type="button" variant="outline" size="sm" className="mt-3" onClick={() => void settings.refetch()}>
          Try again
        </Button>
      </Callout>
    );
  }
  if (!settings.data) return null;
  return (
    <AutoModeEditor
      loaded={settings.data}
      providers={(providers.data ?? []).filter((provider) => provider.kind === "openai_compatible")}
      saving={save.isPending}
      onSave={(next) => save.mutate(next)}
      onReset={() => void settings.refetch()}
    />
  );
}

function AutoModeEditor({
  loaded,
  providers,
  saving,
  onSave,
  onReset,
}: {
  loaded: AutoModeSettings;
  providers: Array<{ id: string; name: string; enabled: boolean }>;
  saving: boolean;
  onSave: (next: AutoModeSettings) => void;
  onReset: () => void;
}) {
  const [draft, setDraft] = useState<AutoModeSettings>(loaded);
  useEffect(() => setDraft(loaded), [loaded]);
  const update = <K extends keyof AutoModeSettings>(key: K, value: AutoModeSettings[K]) =>
    setDraft((current) => ({ ...current, [key]: value }));
  return (
    <Section
      title="Auto mode"
      description="Let a control-plane decision model auto-approve or deny otherwise-default tool calls. It only runs in the default-ask band and can never weaken platform deny or explicit tool-policy require-approval rules."
    >
      <Card className="space-y-4 p-4 sm:p-5">
        <div className="flex items-start justify-between gap-4">
          <div>
            <div className="text-sm font-medium">Enable auto mode</div>
            <p className="text-xs text-muted-foreground">
              The decision model runs in ORBIT, never in the worker. Provider credentials stay in the control plane.
            </p>
          </div>
          <Switch checked={draft.enabled} onCheckedChange={(checked) => update("enabled", checked)} aria-label="Enable auto mode" />
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
          <Field label="Protocol" htmlFor="auto-mode-protocol">
            <Select
              id="auto-mode-protocol"
              value={draft.protocol}
              onChange={(event) => update("protocol", event.target.value as AutoModeSettings["protocol"])}
            >
              <option value="openai_compatible">OpenAI-compatible chat completions</option>
              <option value="system_one">System One native API</option>
            </Select>
          </Field>
          <Field label="Provider" htmlFor="auto-mode-provider">
            <Select
              id="auto-mode-provider"
              value={draft.providerId ?? ""}
              onChange={(event) => update("providerId", event.target.value || null)}
            >
              <option value="">Choose a provider</option>
              {providers.map((provider) => (
                <option key={provider.id} value={provider.id} disabled={!provider.enabled}>
                  {provider.name}{provider.enabled ? "" : " (disabled)"}
                </option>
              ))}
            </Select>
          </Field>
          <Field label="Model" htmlFor="auto-mode-model" hint="The model id sent to the provider.">
            <Input
              id="auto-mode-model"
              value={draft.model ?? ""}
              onChange={(event) => update("model", event.target.value || null)}
              placeholder="gpt-4.1-mini or system-one"
            />
          </Field>
          <Field label="On model failure" htmlFor="auto-mode-fallback">
            <Select
              id="auto-mode-fallback"
              value={draft.fallback}
              onChange={(event) => update("fallback", event.target.value as AutoModeSettings["fallback"])}
            >
              <option value="ask">Ask a human (recommended)</option>
              <option value="deny">Deny the call</option>
            </Select>
          </Field>
          <Field label="Timeout (seconds)" htmlFor="auto-mode-timeout">
            <Input
              id="auto-mode-timeout"
              type="number"
              min={1}
              max={120}
              value={draft.timeoutSeconds}
              onChange={(event) => update("timeoutSeconds", Number(event.target.value))}
            />
          </Field>
          <Field label="Max output tokens" htmlFor="auto-mode-output-tokens">
            <Input
              id="auto-mode-output-tokens"
              type="number"
              min={1}
              max={4096}
              value={draft.maxOutputTokens}
              onChange={(event) => update("maxOutputTokens", Number(event.target.value))}
            />
          </Field>
          <Field label="Max calls per execution" htmlFor="auto-mode-calls">
            <Input
              id="auto-mode-calls"
              type="number"
              min={1}
              value={draft.maxCallsPerExecution}
              onChange={(event) => update("maxCallsPerExecution", Number(event.target.value))}
            />
          </Field>
          <Field label="Max tokens per execution" htmlFor="auto-mode-total-tokens">
            <Input
              id="auto-mode-total-tokens"
              type="number"
              min={1}
              value={draft.maxTokensPerExecution}
              onChange={(event) => update("maxTokensPerExecution", Number(event.target.value))}
            />
          </Field>
        </div>
        <div className="flex flex-wrap gap-2">
          <Button type="button" loading={saving} onClick={() => onSave(draft)}>
            Save auto mode
          </Button>
          <Button type="button" variant="outline" onClick={onReset}>
            Reset
          </Button>
        </div>
      </Card>
    </Section>
  );
}
