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
import {
  AUTO_MODE_LIMITS,
  autoModeDraft,
  parseAutoModeDraft,
  type AutoModeDraft,
  type AutoModeErrors,
  type AutoModeNumberField,
  type AutoModeSettings,
} from "@/lib/auto-mode-settings";
import { request } from "@/lib/http";
import { U32_MAX } from "@/lib/number-field";
import { UNSEEN_PROVIDER } from "@/lib/presentation";
import { catalogOf } from "@/lib/provider-meta";
import { useMe, useProviders } from "@/lib/queries";
import { relativeTime } from "@/lib/utils";
import { errorMessage, type components } from "@orbit/api-client";

type AutoModeTestResponse = components["schemas"]["AutoModeTestResponse"];
type AutoModeStatus = components["schemas"]["AutoModeStatusResponse"];

const NUMBER_FIELDS: Array<{ field: AutoModeNumberField; label: string; id: string }> = [
  { field: "timeoutSeconds", label: "Timeout (seconds)", id: "auto-mode-timeout" },
  { field: "maxOutputTokens", label: "Max output tokens", id: "auto-mode-output-tokens" },
  { field: "maxCallsPerExecution", label: "Max calls per execution", id: "auto-mode-calls" },
  { field: "maxTokensPerExecution", label: "Max tokens per execution", id: "auto-mode-total-tokens" },
];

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
  // Only without data: a later read that fails must not take a half-filled form away.
  if (settings.isError && !settings.data) {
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
      providersLoaded={providers.isSuccess}
      canManage={canManage}
      status={status.data}
      statusLoading={status.isLoading}
      saving={save.isPending}
      testing={test.isPending}
      testResult={testResult}
      onTest={(next) => {
        setTestResult(null);
        test.mutate(next);
      }}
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
  providersLoaded,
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
  providersLoaded: boolean;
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
  const [draft, setDraft] = useState<AutoModeDraft>(() => autoModeDraft(loaded));
  const [errors, setErrors] = useState<AutoModeErrors>({});
  // A result says something about the values it was asked with, and about no others.
  const testValues = JSON.stringify([
    draft.protocol, draft.providerId, draft.model, draft.fallback, draft.timeoutSeconds, draft.maxOutputTokens,
  ]);
  const [testedValues, setTestedValues] = useState("");
  useEffect(() => {
    setDraft(autoModeDraft(loaded));
    setErrors({});
  }, [loaded]);
  const update = <K extends keyof AutoModeDraft>(key: K, value: AutoModeDraft[K]) =>
    setDraft((current) => ({ ...current, [key]: value }));
  /** Check the form as the API will; send it only when nothing is wrong. */
  const submit = (purpose: "save" | "test") => {
    const parsed = parseAutoModeDraft(draft, purpose);
    setErrors(parsed.errors ?? {});
    if (!parsed.settings) return;
    if (purpose === "save") return onSave(parsed.settings);
    setTestedValues(testValues);
    onTest(parsed.settings);
  };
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
            <Field label="Provider" htmlFor="auto-mode-provider" error={errors.providerId}>
              <Select
                id="auto-mode-provider"
                value={draft.providerId ?? ""}
                onChange={(event) => update("providerId", event.target.value || null)}
              >
                <option value="">Choose a provider</option>
                {draft.providerId && !selectedProvider ? (
                  <option value={draft.providerId}>{providersLoaded ? UNSEEN_PROVIDER : "The stored provider"}</option>
                ) : null}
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
              error={errors.model}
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
                  placeholder="For example: gpt-4.1-mini or system-one"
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
            {NUMBER_FIELDS.map(({ field, label, id }) => (
              <Field key={field} label={label} htmlFor={id} error={errors[field]}>
                <Input
                  id={id}
                  type="number"
                  inputMode="numeric"
                  min={AUTO_MODE_LIMITS[field].min}
                  max={AUTO_MODE_LIMITS[field].max ?? U32_MAX}
                  value={draft[field]}
                  onChange={(event) => update(field, event.target.value)}
                />
              </Field>
            ))}
          </div>
        </fieldset>
        {testResult && testedValues === testValues ? (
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
            <Button type="button" loading={saving} onClick={() => submit("save")}>
              Save auto mode
            </Button>
            <Button type="button" variant="outline" loading={testing} onClick={() => submit("test")}>
              Test connection
            </Button>
            <Button
              type="button"
              variant="outline"
              onClick={() => {
                // The read below changes nothing here when the stored settings are the same.
                setDraft(autoModeDraft(loaded));
                setErrors({});
                onReset();
              }}
            >
              Reset
            </Button>
          </div>
        ) : (
          <p className="text-[13px] text-muted-foreground">
            Your role can view these settings but not change or test them. Ask an Owner.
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
