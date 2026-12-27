"use client";

import { useRef, useState } from "react";
import Link from "next/link";
import { useParams, useRouter } from "next/navigation";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Download, Ellipsis, ListPlus, Pause, Pencil, Play, Trash2, Zap } from "lucide-react";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
import { exportResource } from "@/components/export-resource-button";
import { LoadFailure } from "@/components/load-failure";
import { useResourceTitle } from "@/components/shell/use-resource-title";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { DescriptionList } from "@/components/ui/description-list";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { PageHeader } from "@/components/ui/page-header";
import { ResourceAccess } from "@/components/ui/resource-access";
import { Skeleton } from "@/components/ui/skeleton";
import { Status } from "@/components/ui/status";
import {
  COMPAT_FLAGS,
  PROVIDER_STATUS,
  catalogDiff,
  catalogOf,
  endpointLabel,
  explainTestError,
  kindLabel,
  latencyLabel,
  plural,
  providerState,
  storedTest,
} from "@/lib/provider-meta";
import { deleteFailureMessage, stillUsedMessage } from "@/lib/delete-impact";
import {
  deleteProvider,
  setProviderEnabled,
  usageSummary,
  useProvider,
  useProviderUsage,
  useTestProvider,
} from "@/lib/providers";
import { queryKeys, useLicense } from "@/lib/queries";
import { formatDateTime, relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

/** How many catalog entries show before the rest fold away. */
const CATALOG_PREVIEW = 24;

export default function ProviderPage() {
  const params = useParams<{ id: string }>();
  const providerId = params.id;
  const router = useRouter();
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const provider = useProvider(providerId);
  // Test, edit, enable, disable, delete and importing the model list are for roles that
  // manage model providers. So is the list of what uses the provider.
  const canWrite = useCan("providers:write", provider.data?.canManage);
  const usage = useProviderUsage(providerId, Boolean(provider.data) && canWrite.allowed);
  const runTest = useTestProvider();
  const [testing, setTesting] = useState(false);
  const [importing, setImporting] = useState(false);
  const [showAllModels, setShowAllModels] = useState(false);
  const moreRef = useRef<HTMLButtonElement>(null);

  const license = useLicense();
  const features = license.data?.license.features ?? [];
  const accessControl = features.includes("teams") && features.includes("resource_permissions");

  // Two provider tabs should be told apart by name.
  useResourceTitle(provider.data?.name, "Model providers");

  const toggle = useMutation({
    mutationFn: (enabled: boolean) => setProviderEnabled(providerId, enabled),
    onSuccess: (_result, enabled) => {
      toast.success(enabled ? "Provider enabled" : "Provider disabled");
      void queryClient.invalidateQueries({ queryKey: queryKeys.providers });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  const remove = useMutation({
    mutationFn: () => deleteProvider(providerId),
    onSuccess: async () => {
      toast.success("Provider deleted");
      router.push("/models");
      await queryClient.invalidateQueries({ queryKey: queryKeys.providers });
    },
    onError: (error) => toast.error(deleteFailureMessage("provider", error, errorMessage(error))),
  });

  if (provider.isLoading) {
    return (
      <div className="space-y-6" aria-busy>
        <div className="space-y-2">
          <Skeleton className="h-5 w-32" />
          <Skeleton className="h-9 w-72 max-w-full" />
          <Skeleton className="h-5 w-96 max-w-full" />
        </div>
        <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_21rem]">
          <div className="space-y-6">
            <Skeleton className="h-56 rounded-xl" />
            <Skeleton className="h-40 rounded-xl" />
          </div>
          <Skeleton className="h-64 rounded-xl" />
        </div>
      </div>
    );
  }
  if (!provider.data) {
    return (
      <LoadFailure
        noun="provider"
        error={provider.error}
        back={{ href: "/models", label: "Back to model providers" }}
        onRetry={() => void provider.refetch()}
        retrying={provider.isFetching}
      />
    );
  }

  const data = provider.data;
  const config = (data.config ?? {}) as Record<string, unknown>;
  const compat = (config.compat ?? {}) as Record<string, boolean>;
  const catalog = catalogOf(config);
  const model = String(config.model ?? "");
  const isEndpoint = data.kind !== "harness_managed";
  const state = providerState(data);
  const test = storedTest(data);
  const failure = test && !test.ok ? explainTestError(test.error) : null;
  // The usage list is only served to people who may manage the provider.
  const usedBy = usage.data?.usedBy ?? [];
  const inUse = usedBy.length > 0;

  /** Menus close before a dialog opens, so focus would land on the page body afterwards. */
  const refocusMenu = () => requestAnimationFrame(() => moreRef.current?.focus());

  async function testConnection() {
    setTesting(true);
    try {
      const outcome = await runTest(data.id);
      if (outcome.ok) toast.success(outcome.summary);
      else toast.error(outcome.summary);
    } finally {
      setTesting(false);
    }
  }

  /** Fetch what the endpoint lists, say what would change, and replace the catalog on a yes. */
  async function importModelList() {
    setImporting(true);
    try {
      const outcome = await runTest(data.id);
      if (!outcome.ok) {
        toast.error(outcome.summary);
        return;
      }
      if (!outcome.models.length) {
        toast.error("The endpoint listed no models.");
        return;
      }
      const diff = catalogDiff(catalog, outcome.models, model);
      if (diff.unchanged) {
        toast.success("The model list is already up to date.");
        return;
      }
      const ok = await confirm({
        title: `Import ${plural(outcome.models.length, "model", "models")} from the endpoint?`,
        description: [
          `This replaces the stored list: ${diff.added} added, ${diff.removed} removed.`,
          diff.keepsDefault ? "" : ` The default model ${model} is not in the new list; it stays the default until you change it.`,
          inUse ? " Agents that picked a removed model keep it and may fail." : "",
        ].join(""),
        confirmLabel: "Import model list",
      });
      if (!ok) return;
      const imported = await runTest(data.id, { importModels: true });
      if (imported.ok) toast.success("Model list imported");
      else toast.error(imported.summary);
    } finally {
      setImporting(false);
    }
  }

  async function confirmDisable() {
    const ok = await confirm({
      title: `Disable provider ${data.name}?`,
      description: inUse
        ? `Runs of ${usageSummary(usage.data!)} fail until it is enabled again. Nothing is deleted.`
        : usage.isSuccess
          ? "Nothing uses it right now. Nothing is deleted, and you can enable it again."
          : "Agents that use it cannot run until it is enabled again. Nothing is deleted.",
      confirmLabel: "Disable provider",
    });
    refocusMenu();
    if (ok) toggle.mutate(false);
  }

  async function confirmDelete() {
    // The API refuses this delete; say so now instead of after a confirmation.
    if (inUse) {
      toast.error(stillUsedMessage("provider", [usageSummary(usage.data!)]));
      return;
    }
    const ok = await confirm({
      title: `Delete provider ${data.name}?`,
      description: "Its stored credential is deleted with it. This cannot be undone.",
      confirmLabel: "Delete provider",
      destructive: true,
    });
    refocusMenu();
    if (ok) remove.mutate();
  }

  const shownCatalog = showAllModels ? catalog : catalog.slice(0, CATALOG_PREVIEW);
  // The default leads the list, so it is never behind "show all".
  const orderedCatalog = model && catalog.includes(model) ? [model, ...shownCatalog.filter((item) => item !== model)] : shownCatalog;
  const supported = COMPAT_FLAGS.filter((flag) =>
    flag.key === "streaming" || flag.key === "modelsEndpoint" ? compat[flag.key] !== false : Boolean(compat[flag.key]),
  );
  const unsupported = COMPAT_FLAGS.filter((flag) => !supported.includes(flag));

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: "/models", label: "Model providers" }}
        title={data.name}
        description={`${kindLabel(data.kind)} · ${endpointLabel(data)}`}
        meta={
          <div role="status" className="flex flex-wrap items-center gap-x-4 gap-y-1.5">
            <Status meta={PROVIDER_STATUS[state]} />
            <span className="text-[13px] text-muted-foreground">
              {test
                ? test.ok
                  ? `Answered in ${latencyLabel(test.latencyMs)}, tested ${relativeTime(data.lastTest!.at)}`
                  : `Tested ${relativeTime(data.lastTest!.at)}`
                : isEndpoint
                  ? "No test since the connection last changed"
                  : "The harness signs in and tests it"}
            </span>
          </div>
        }
        actions={
          <>
            {isEndpoint && canWrite.allowed ? (
              <Button variant="outline" onClick={() => void testConnection()} loading={testing}>
                <Zap /> Test connection
              </Button>
            ) : null}
            {canWrite.allowed ? (
              <Button asChild variant="outline">
                <Link href={`/models/${data.id}/edit`}>
                  <Pencil /> Edit
                </Link>
              </Button>
            ) : null}
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button ref={moreRef} variant="outline" size="icon" aria-label="More actions">
                  <Ellipsis />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                {!canWrite.allowed ? null : data.enabled ? (
                  <DropdownMenuItem onSelect={() => void confirmDisable()} disabled={toggle.isPending}>
                    <Pause /> Disable
                  </DropdownMenuItem>
                ) : (
                  <DropdownMenuItem onSelect={() => toggle.mutate(true)} disabled={toggle.isPending}>
                    <Play /> Enable
                  </DropdownMenuItem>
                )}
                <DropdownMenuItem onSelect={() => void exportResource("providers", data.id, data.name)}>
                  <Download /> Export as YAML
                </DropdownMenuItem>
                {canWrite.allowed ? (
                  <>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem destructive onSelect={() => void confirmDelete()}>
                      <Trash2 /> Delete provider
                    </DropdownMenuItem>
                  </>
                ) : null}
              </DropdownMenuContent>
            </DropdownMenu>
          </>
        }
      />

      {/* One message at a time, most urgent first. */}
      <>
        {!data.enabled ? (
          <Callout
            tone="info"
            title="This provider is disabled"
            action={
              canWrite.allowed ? (
                <Button size="sm" variant="outline" onClick={() => toggle.mutate(true)} loading={toggle.isPending}>
                  Enable
                </Button>
              ) : undefined
            }
          >
            {inUse
              ? `Runs of ${usageSummary(usage.data!)} fail until it is enabled again.`
              : "Agents that use it cannot run until it is enabled again."}
          </Callout>
        ) : failure ? (
          <Callout
            tone="danger"
            title="The last test failed"
            action={
              canWrite.allowed ? (
                <Button asChild size="sm" variant="outline">
                  <Link href={`/models/${data.id}/edit#connection`}>Edit the connection</Link>
                </Button>
              ) : undefined
            }
          >
            <span className="break-words">
              {failure.message} {failure.check}
            </span>
          </Callout>
        ) : isEndpoint && !data.hasCredential ? (
          <Callout
            tone="warning"
            title="No credential stored"
            action={
              canWrite.allowed ? (
                <Button asChild size="sm" variant="outline">
                  <Link href={`/models/${data.id}/edit#connection`}>Add a credential</Link>
                </Button>
              ) : undefined
            }
          >
            Hosted APIs refuse requests without one; a local endpoint may not need it.
          </Callout>
        ) : null}
      </>

      <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_21rem] lg:items-start [&>*]:min-w-0">
        <div className="space-y-6">
          <Card>
            <CardHeader className="flex-row flex-wrap items-start justify-between gap-3">
              <div className="min-w-0 space-y-1.5">
                <CardTitle>Models</CardTitle>
                <p className="text-[13px] text-muted-foreground">
                  {isEndpoint
                    ? "The models agents can pick from this provider, and the one they get when they pick none."
                    : "The models agents can pick. With no list, any model the harness defines is allowed."}
                </p>
              </div>
              {isEndpoint && canWrite.allowed ? (
                <Button size="sm" variant="outline" onClick={() => void importModelList()} loading={importing}>
                  <ListPlus /> Import model list
                </Button>
              ) : null}
            </CardHeader>
            <CardContent className="space-y-4">
              <DescriptionList
                items={[
                  {
                    label: "Default model",
                    value: model || (isEndpoint ? "Not set" : "Harness default"),
                    mono: Boolean(model),
                  },
                ]}
              />
              {catalog.length ? (
                <div className="space-y-2">
                  <p className="text-[13px] font-medium">
                    Model list <span className="tabular font-normal text-muted-foreground">{catalog.length}</span>
                  </p>
                  <ul className="flex flex-wrap gap-1.5">
                    {orderedCatalog.map((item) => (
                      <li key={item}>
                        <Badge variant={item === model ? "default" : "secondary"} className="max-w-full font-mono">
                          <span className="truncate">{item}</span>
                          {item === model ? <span className="ml-1.5 font-sans font-medium">default</span> : null}
                        </Badge>
                      </li>
                    ))}
                  </ul>
                  {catalog.length > CATALOG_PREVIEW ? (
                    <button
                      type="button"
                      aria-expanded={showAllModels}
                      onClick={() => setShowAllModels((value) => !value)}
                      className="rounded text-[13px] font-medium text-primary underline-offset-4 hover:underline"
                    >
                      {showAllModels ? "Show fewer" : `Show all ${catalog.length} models`}
                    </button>
                  ) : null}
                </div>
              ) : (
                <p className="text-[13px] text-muted-foreground">
                  {isEndpoint
                    ? "No model list is saved, so agents type a model ID by hand. Import model list fills it from the endpoint."
                    : "No model list is saved, so agents can use any model the harness defines."}
                </p>
              )}
            </CardContent>
          </Card>

          {isEndpoint ? (
            <Card>
              <CardHeader>
                <CardTitle>Limits and support</CardTitle>
              </CardHeader>
              <CardContent className="space-y-4">
                <DescriptionList
                  items={[
                    {
                      label: "Context window",
                      value: config.contextWindow ? `${Number(config.contextWindow).toLocaleString()} tokens` : "Endpoint default",
                    },
                    {
                      label: "Max output per response",
                      value: config.maxOutputTokens ? `${Number(config.maxOutputTokens).toLocaleString()} tokens` : "Endpoint default",
                    },
                    data.kind === "openai_compatible" && {
                      label: "Supports",
                      value: supported.length ? supported.map((flag) => flag.title).join(", ") : "Nothing declared",
                    },
                    data.kind === "openai_compatible" &&
                      unsupported.length > 0 && {
                        label: "Does not support",
                        value: <span className="font-normal text-muted-foreground">{unsupported.map((flag) => flag.title).join(", ")}</span>,
                      },
                  ]}
                />
              </CardContent>
            </Card>
          ) : null}
        </div>

        <div className="space-y-6">
          {usage.isSuccess ? (
            <Card>
              <CardHeader>
                <CardTitle>
                  Used by{" "}
                  {inUse ? (
                    <span className="tabular font-normal text-muted-foreground">
                      {usedBy.length}
                      {usage.data.truncated ? "+" : ""}
                    </span>
                  ) : null}
                </CardTitle>
              </CardHeader>
              <CardContent>
                {inUse ? (
                  <>
                    <ul className="divide-y text-[13px]">
                      {usedBy.map((label) => (
                        <li key={label} className="break-words py-2 first:pt-0 last:pb-0 first-letter:uppercase">
                          {label}
                        </li>
                      ))}
                    </ul>
                    {usage.data.truncated ? (
                      <p className="mt-3 text-[13px] text-muted-foreground">More use it than are listed here.</p>
                    ) : null}
                  </>
                ) : (
                  <p className="text-[13px] text-muted-foreground">
                    No agent or agent team uses this provider yet.
                  </p>
                )}
              </CardContent>
            </Card>
          ) : null}

          <Card>
            <CardHeader>
              <CardTitle>Details</CardTitle>
            </CardHeader>
            <CardContent>
              <DescriptionList
                items={[
                  { label: "Type", value: kindLabel(data.kind) },
                  isEndpoint
                    ? { label: "Base URL", value: <span className="break-all">{endpointLabel(data)}</span>, mono: true }
                    : { label: "Harness", value: endpointLabel(data) },
                  {
                    label: "Credential",
                    value: data.hasCredential ? "Stored, encrypted" : isEndpoint ? "Not set" : "Harness signs in",
                  },
                  accessControl && {
                    label: "Team & access",
                    value: <ResourceAccess ownerTeamId={data.ownerTeamId} visibility={data.visibility} className="inline-block text-right" />,
                  },
                  { label: "Created", value: formatDateTime(data.createdAt) },
                  { label: "Updated", value: formatDateTime(data.updatedAt) },
                  { label: "ID", value: <span className="select-all">{data.id}</span>, mono: true },
                ]}
              />
            </CardContent>
          </Card>
        </div>
      </div>
    </div>
  );
}
