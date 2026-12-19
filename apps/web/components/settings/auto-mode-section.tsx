"use client";

import { useEffect, useState } from "react";
import Link from "next/link";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { Badge } from "@/components/ui/badge";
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
import { catalogOf } from "@/lib/provider-meta";
import { useMe, useProviders } from "@/lib/queries";
import { relativeTime } from "@/lib/utils";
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

type AutoModeTestResponse = {
  ok: boolean;
  decision?: "allow" | "deny" | "ask";
  source?: string;
  reason?: string;
  risk?: string;
  model?: string;
  protocol?: string;
  providerRequestId?: string;
  latencyMs: number;
  tokens: number;
  fallback?: "ask" | "deny";
  error?: string;
};

type AutoModeDecision = {
  id: number;
  createdAt: string;
  executionId?: string;
  decision?: "allow" | "deny" | "ask";
  source?: string;
  reason?: string;
  risk?: string;
  model?: string;
  tokens: number;
  latencyMs: number;
  protocol?: string;
};

type AutoModeStatus = {
  enabled: boolean;
  recent: AutoModeDecision[];
};

const autoModeQueryKey = ["settings", "auto-mode"] as const;
const autoModeStatusQueryKey = ["settings", "auto-mode", "status"] as const;

export function AutoModeSection() {
  const queryClient = useQueryClient();
  const me = useMe();
  // Reading needs settings:read (the page checks it); saving and testing need settings:write.
  const canManage = hasPermission(me.data?.permissions, "settings:write");
  const providers = useProviders();
  const settings = useQuery({
    queryKey: autoModeQueryKey,
    queryFn: () => request<AutoModeSettings>("/api/v1/settings/auto-mode"),
  });
  const status = useQuery({
    queryKey: autoModeStatusQueryKey,
    queryFn: () => request<AutoModeStatus>("/api/v1/settings/auto-mode/status"),
  });
  const [testResult, setTestResult] = useState<AutoModeTestResponse | null>(null);
  const save = useMutation({
    mutationFn: (edited: AutoModeSettings) =>
      request<AutoModeSettings>("/api/v1/settings/auto-mode", {
        method: "PUT",
        body: JSON.stringify({ settings: edited }),
      }),
    onSuccess: (saved) => {
      queryClient.setQueryData(autoModeQueryKey, saved);
      void queryClient.invalidateQueries({ queryKey: autoModeStatusQueryKey });
      toast.success("Auto mode settings saved");
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  const test = useMutation({
    mutationFn: (edited: AutoModeSettings) =>
      request<AutoModeTestResponse>("/api/v1/settings/auto-mode/test", {
        method: "POST",
        body: JSON.stringify({ settings: edited }),
      }),
    onSuccess: (result) => {
      setTestResult(result);
      void queryClient.invalidateQueries({ queryKey: autoModeStatusQueryKey });
      if (result.ok) toast.success("Auto mode connection test succeeded");
      else toast.error(result.error ?? "Auto mode connection test failed");
    },
    onError: (error) => {
      setTestResult({ ok: false, latencyMs: 0, tokens: 0, error: errorMessage(error) });
      toast.error(errorMessage(error));
    },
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
      providers={(providers.data ?? [])
        .filter((provider) => provider.kind === "openai_compatible")
        .map((provider) => ({
          id: provider.id,
          name: provider.name,
          enabled: provider.enabled,
          models: catalogOf((provider as { config?: unknown }).config),
        }))}
      canManage={canManage}
      status={status.data}
      statusLoading={status.isLoading}
      saving={save.isPending}
      testing={test.isPending}
      testResult={testResult}
      onTest={(next) => test.mutate(next)}
      onSave={(next) => save.mutate(next)}
      onReset={() => {
        setTestResult(null);
        void settings.refetch();
      }}
    />
  );
}

function AutoModeEditor({
  loaded,
  providers,
  canManage,
  status,
  statusLoading,
  saving,
  testing,
  testResult,
  onSave,
  onTest,
  onReset,
}: {
  loaded: AutoModeSettings;
  providers: Array<{ id: string; name: string; enabled: boolean; models: string[] }>;
  canManage: boolean;
  status: AutoModeStatus | undefined;
  statusLoading: boolean;
  saving: boolean;
  testing: boolean;
  testResult: AutoModeTestResponse | null;
  onSave: (next: AutoModeSettings) => void;
  onTest: (next: AutoModeSettings) => void;
  onReset: () => void;
}) {
  const [draft, setDraft] = useState<AutoModeSettings>(loaded);
  useEffect(() => setDraft(loaded), [loaded]);
  const update = <K extends keyof AutoModeSettings>(key: K, value: AutoModeSettings[K]) =>
    setDraft((current) => ({ ...current, [key]: value }));
  const selectedProvider = providers.find((provider) => provider.id === draft.providerId);
  const models = selectedProvider?.models ?? [];
  return (
    <Section title="Configuration">
      <Card className="space-y-4 p-4 sm:p-5">
        {/* A disabled fieldset disables every control in it: a read-only view for settings:read. */}
        <fieldset disabled={!canManage} className="min-w-0 space-y-4">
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
            <Field
              label="Model"
              htmlFor="auto-mode-model"
              hint={
                models.length
                  ? "Models from this provider's catalog."
                  : "This provider has no model list yet. Fetch models on the provider page or enter the model id."
              }
            >
              {models.length ? (
                <Select
                  id="auto-mode-model"
                  value={draft.model ?? ""}
                  onChange={(event) => update("model", event.target.value || null)}
                >
                  <option value="">Choose a model</option>
                  {draft.model && !models.includes(draft.model) ? (
                    <option value={draft.model}>{draft.model} (not in provider list)</option>
                  ) : null}
                  {models.map((model) => (
                    <option key={model} value={model}>
                      {model}
                    </option>
                  ))}
                </Select>
              ) : (
                <Input
                  id="auto-mode-model"
                  value={draft.model ?? ""}
                  onChange={(event) => update("model", event.target.value || null)}
                  placeholder="gpt-4.1-mini or system-one"
                />
              )}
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
        </fieldset>
        {testResult ? (
          <Callout
            tone={testResult.ok ? "info" : "danger"}
            title={testResult.ok ? "Connection test passed" : "Connection test failed"}
          >
            {testResult.ok ? (
              <p>
                Decision <span className="font-medium text-foreground">{testResult.decision}</span>
                {testResult.reason ? ` — ${testResult.reason}` : ""}
                {testResult.model ? ` · model ${testResult.model}` : ""}
                {` · ${testResult.latencyMs} ms`}
                {testResult.tokens ? ` · ${testResult.tokens} tokens` : ""}
              </p>
            ) : (
              <p>
                {testResult.error ?? "The decision model did not answer."}
                {testResult.fallback ? ` Fallback for real calls: ${testResult.fallback}.` : ""}
              </p>
            )}
          </Callout>
        ) : null}
        {canManage ? (
          <div className="flex flex-wrap gap-2">
            <Button type="button" loading={saving} onClick={() => onSave(draft)}>
              Save auto mode
            </Button>
            <Button type="button" variant="outline" loading={testing} onClick={() => onTest(draft)}>
              Test connection
            </Button>
            <Button type="button" variant="outline" onClick={onReset}>
              Reset
            </Button>
          </div>
        ) : (
          <p className="text-[13px] text-muted-foreground">
            Your role can view these settings but not change or test them.
          </p>
        )}
      </Card>

      <Section
        title="Recent classifier decisions"
        description="Auto mode only records a decision when a run reaches the default-ask band. Each decision also appears on the execution timeline and in the audit log."
      >
        <Card className="p-4 sm:p-5">
          {statusLoading ? (
            <Skeleton className="h-24" />
          ) : status?.recent.length ? (
            <ul className="divide-y">
              {status.recent.map((item) => (
                <li key={item.id} className="flex flex-col gap-1 py-3 first:pt-0 last:pb-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <Badge
                      variant={
                        item.decision === "allow"
                          ? "success"
                          : item.decision === "deny"
                            ? "destructive"
                            : "warning"
                      }
                    >
                      {item.decision ?? "ask"}
                    </Badge>
                    {item.executionId ? (
                      <Link
                        href={`/executions/${item.executionId}`}
                        className="text-sm font-medium underline-offset-4 hover:underline"
                      >
                        Open execution
                      </Link>
                    ) : null}
                    <span className="text-xs text-muted-foreground">
                      {relativeTime(item.createdAt)}
                      {item.source ? ` · ${item.source}` : ""}
                      {item.model ? ` · ${item.model}` : ""}
                      {item.latencyMs ? ` · ${item.latencyMs} ms` : ""}
                      {item.tokens ? ` · ${item.tokens} tokens` : ""}
                    </span>
                  </div>
                  {item.reason ? (
                    <p className="text-[13px] text-muted-foreground">{item.reason}</p>
                  ) : null}
                </li>
              ))}
            </ul>
          ) : (
            <p className="text-[13px] text-muted-foreground">
              No classifier decisions yet. It only runs when an agent reaches the default-ask band
              (for example a Prepare-level write or side effect).
            </p>
          )}
        </Card>
      </Section>
    </Section>
  );
}
