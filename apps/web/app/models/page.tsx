"use client";

import { Suspense, useMemo, useState } from "react";
import Link from "next/link";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Boxes, Plus, Zap } from "lucide-react";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
import { BulkAccessDialog } from "@/components/bulk-access-dialog";
import { ImportPortableButton } from "@/components/import-portable-dialog";
import { Button } from "@/components/ui/button";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { Checkbox } from "@/components/ui/checkbox";
import { EmptyState } from "@/components/ui/empty-state";
import { PageHeader } from "@/components/ui/page-header";
import {
  ListCard,
  ListCount,
  ListRow,
  ListSkeleton,
  ListToolbar,
  ROW_LINK,
  SearchField,
  SelectionBar,
  toggleId,
  toggleShown,
} from "@/components/ui/resource-list";
import { Segmented } from "@/components/ui/segmented";
import { Select } from "@/components/ui/select";
import { ResourceAccess } from "@/components/ui/resource-access";
import { Status } from "@/components/ui/status";
import {
  PROVIDER_STATUS,
  catalogOf,
  endpointLabel,
  explainTestError,
  kindLabel,
  plural,
  providerState,
  type ProviderKind,
} from "@/lib/provider-meta";
import { useTestProvider } from "@/lib/providers";
import { queryKeys, useLicense, useProviders } from "@/lib/queries";
import { listAccessTeams } from "@/lib/access-teams";
import type { ProviderView } from "@/lib/types";
import { relativeTime } from "@/lib/utils";

type Filter = "all" | ProviderKind;

const FILTER_LABEL: Record<Filter, string> = {
  all: "All",
  openai_compatible: "OpenAI-compatible",
  anthropic: "Anthropic",
  harness_managed: "Harness-managed",
};
const isFilter = (value: string | null): value is Filter => value !== null && value in FILTER_LABEL;

const VISIBILITY_LABEL: Record<string, string> = { private: "Private", team: "Team", org: "Organization" };

function modelOf(provider: ProviderView): string {
  return String(((provider.config ?? {}) as Record<string, unknown>).model ?? "");
}

export default function ModelsPage() {
  // `useSearchParams` suspends during prerendering.
  return (
    <Suspense fallback={<ListSkeleton />}>
      <ModelsList />
    </Suspense>
  );
}

function ModelsList() {
  // Adding, importing and testing providers is for roles that manage model providers.
  // Changing access in bulk is for roles that can change settings.
  const canWrite = useCan("providers:write");
  const canShare = useCan("settings:write");
  const providers = useProviders();
  const testProvider = useTestProvider();
  const queryClient = useQueryClient();
  const router = useRouter();
  const pathname = usePathname();
  const params = useSearchParams();

  // Filters live in the URL, so a filtered view can be linked and survives Back.
  const search = params.get("q") ?? "";
  const filter: Filter = isFilter(params.get("type")) ? (params.get("type") as Filter) : "all";
  const teamFilter = params.get("team") ?? "all";
  const visibilityFilter = params.get("access") ?? "all";
  function setParams(changes: Record<string, string>) {
    const next = new URLSearchParams(params.toString());
    for (const [key, value] of Object.entries(changes)) {
      if (!value || value === "all") next.delete(key);
      else next.set(key, value);
    }
    const query = next.toString();
    router.replace(query ? `${pathname}?${query}` : pathname, { scroll: false });
  }
  const clearFilters = () => router.replace(pathname, { scroll: false });

  // Team and private access are licensed. Without the licence every provider is visible
  // to the organization, so the column and its two filters would only repeat that.
  const license = useLicense();
  const features = license.data?.license.features ?? [];
  const accessControl = features.includes("teams") && features.includes("resource_permissions");
  // A checkbox is worth showing only when a bulk action follows it.
  const canSelect = canWrite.allowed || (accessControl && canShare.allowed);
  const accessTeams = useQuery({
    queryKey: ["access-teams"],
    queryFn: listAccessTeams,
    staleTime: 60_000,
    enabled: accessControl,
  });

  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [bulkOpen, setBulkOpen] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testingId, setTestingId] = useState<string | null>(null);

  const all = useMemo(() => providers.data ?? [], [providers.data]);
  const noProviders = providers.isSuccess && all.length === 0;
  const counts = useMemo(() => {
    const result: Record<Filter, number> = { all: all.length, openai_compatible: 0, anthropic: 0, harness_managed: 0 };
    for (const provider of all) if (provider.kind in result) result[provider.kind as ProviderKind] += 1;
    return result;
  }, [all]);
  const visible = useMemo(() => {
    const terms = search.toLowerCase().split(/\s+/).filter(Boolean);
    return all.filter((provider) => {
      if (filter !== "all" && provider.kind !== filter) return false;
      if (accessControl) {
        if (teamFilter === "none" && provider.ownerTeamId) return false;
        if (teamFilter !== "all" && teamFilter !== "none" && provider.ownerTeamId !== teamFilter) return false;
        if (visibilityFilter !== "all" && provider.visibility !== visibilityFilter) return false;
      }
      const haystack = [
        provider.name,
        kindLabel(provider.kind),
        endpointLabel(provider),
        modelOf(provider),
        ...catalogOf(provider.config),
      ]
        .join(" ")
        .toLowerCase();
      return terms.every((term) => haystack.includes(term));
    });
  }, [all, filter, search, teamFilter, visibilityFilter, accessControl]);

  // Bulk actions act on what is selected and on screen.
  const shownSelected = visible.filter((provider) => selected.has(provider.id));
  const testable = shownSelected.filter((provider) => provider.kind !== "harness_managed");

  async function testSelected() {
    setTesting(true);
    try {
      const outcomes = await Promise.all(testable.map((provider) => testProvider(provider.id)));
      const failed = outcomes.filter((outcome) => !outcome.ok).length;
      const reachable = outcomes.length - failed;
      if (failed) {
        toast.error(
          reachable
            ? `${plural(failed, "provider", "providers")} failed the test; ${reachable} reachable.`
            : `${plural(failed, "provider", "providers")} failed the test.`,
        );
      } else {
        toast.success(`${plural(reachable, "provider", "providers")} reachable.`);
      }
    } finally {
      setTesting(false);
    }
  }

  async function testOne(provider: { id: string; name: string }) {
    setTestingId(provider.id);
    try {
      const outcome = await testProvider(provider.id);
      // The row's status and reason carry the detail; the toast confirms which one ran.
      if (outcome.ok) toast.success(`${provider.name}: ${outcome.summary}`);
      else toast.error(`${provider.name}: ${outcome.summary}`);
    } finally {
      setTestingId(null);
    }
  }

  // What is narrowing the list, in words, for the filtered-empty state.
  const activeFilters = [
    search ? `“${search}”` : null,
    filter !== "all" ? FILTER_LABEL[filter] : null,
    accessControl && teamFilter !== "all"
      ? teamFilter === "none"
        ? "no team"
        : (accessTeams.data?.find((team) => team.id === teamFilter)?.name ?? "one team")
      : null,
    accessControl && visibilityFilter !== "all" ? `${VISIBILITY_LABEL[visibilityFilter] ?? visibilityFilter} access` : null,
  ].filter((item): item is string => Boolean(item));

  return (
    <div className="space-y-6">
      <PageHeader
        title="Model providers"
        description={
          <>
            Where agents get their models.{" "}
            <span className="max-sm:hidden">
              An OpenAI-compatible endpoint, the Anthropic API, or a provider a harness signs in to.{" "}
            </span>
            <Link href="/documentation/guide/providers" className="font-medium text-primary underline-offset-4 hover:underline">
              How providers work
            </Link>
          </>
        }
        actions={
          canWrite.allowed ? (
            <div className="flex flex-wrap gap-2">
              <Button asChild>
                <Link href="/models/new">
                  <Plus /> New provider
                </Link>
              </Button>
              <ImportPortableButton />
            </div>
          ) : undefined
        }
      />

      {/* With nothing to filter, the empty state stands alone. */}
      {noProviders ? null : (
      <ListToolbar>
        <SearchField
          value={search}
          onChange={(value) => setParams({ q: value })}
          placeholder="Filter by name, URL or model"
          label="Filter providers"
        />
        <Segmented
          label="Provider type"
          value={filter}
          onChange={(value) => setParams({ type: value })}
          options={(Object.keys(FILTER_LABEL) as Filter[]).map((value) => ({
            value,
            label: FILTER_LABEL[value],
            count: providers.data ? counts[value] : undefined,
          }))}
        />
        {accessControl ? (
          <div className="flex flex-wrap gap-2">
            <Select
              aria-label="Access team"
              value={teamFilter}
              onChange={(event) => setParams({ team: event.target.value })}
              className="w-auto min-w-40"
            >
              <option value="all">All access teams</option>
              <option value="none">No access team</option>
              {(accessTeams.data ?? []).map((team) => (
                <option key={team.id} value={team.id}>
                  {team.name}
                </option>
              ))}
            </Select>
            <Select
              aria-label="Filter by access"
              value={visibilityFilter}
              onChange={(event) => setParams({ access: event.target.value })}
              className="w-auto min-w-40"
            >
              <option value="all">All access</option>
              <option value="private">Private</option>
              <option value="team">Team</option>
              <option value="org">Organization</option>
            </Select>
          </div>
        ) : null}
      </ListToolbar>
      )}

      <SelectionBar
        floating
        count={shownSelected.length}
        noun="providers"
        allShownSelected={visible.length > 0 && visible.every((provider) => selected.has(provider.id))}
        onSelectAllShown={(checked) => setSelected((current) => toggleShown(current, visible.map((provider) => provider.id), checked))}
        onClear={() => setSelected(new Set())}
      >
        {canWrite.allowed ? (
          <Button size="sm" variant="outline" onClick={() => void testSelected()} loading={testing} disabled={!testable.length}>
            <Zap /> Test connection
          </Button>
        ) : null}
        {accessControl && canShare.allowed ? (
          <Button size="sm" variant="outline" onClick={() => setBulkOpen(true)}>
            Change access
          </Button>
        ) : null}
        {canWrite.allowed && shownSelected.length && !testable.length ? (
          <span className="text-[13px] text-muted-foreground">A harness tests its own providers.</span>
        ) : null}
      </SelectionBar>

      <BulkAccessDialog
        open={bulkOpen}
        onOpenChange={setBulkOpen}
        resource="providers"
        ids={shownSelected.map((provider) => provider.id)}
        onDone={() => {
          setSelected(new Set());
          void queryClient.invalidateQueries({ queryKey: queryKeys.providers });
        }}
      />

      <StaleNotice what="This list" query={providers} />
      {providers.isLoading ? (
        <ListSkeleton />
      ) : providers.isLoadingError ? (
        <LoadError title="Providers could not be loaded" query={providers} />
      ) : visible.length ? (
        <>
          <ListCard columns={["Provider", "Status", "Models", "Updated"]} accessColumn={accessControl ? "Team & access" : undefined} selectable={canSelect}>
            {visible.map((provider) => {
              const isEndpoint = provider.kind !== "harness_managed";
              const model = modelOf(provider);
              const catalog = catalogOf(provider.config);
              const state = providerState(provider);
              const failure = state === "failing" ? explainTestError(provider.lastTest?.error).message : null;
              const modelText = model || (isEndpoint ? "No default model" : "Harness default");
              // A harness keeps its own model list, so an empty one here is not a fact worth a count.
              const countText = isEndpoint || catalog.length ? plural(catalog.length, "model", "models") : null;
              const noCredential = isEndpoint && !provider.hasCredential;
              const credential = provider.hasCredential
                ? "Credential stored"
                : isEndpoint
                  ? "No credential"
                  : "Harness signs in";
              const isSelected = selected.has(provider.id);
              return (
                <ListRow
                  key={provider.id}
                  selected={isSelected}
                  checkbox={
                    canSelect ? (
                      // The padding makes the target 32px without moving the box, so a near
                      // miss does not open the provider.
                      <label className="-m-2 flex cursor-pointer p-2">
                        <Checkbox
                          aria-label={`Select ${provider.name}`}
                          checked={isSelected}
                          onChange={(event) => setSelected((current) => toggleId(current, provider.id, event.target.checked))}
                        />
                      </label>
                    ) : undefined
                  }
                  name={
                    <>
                      <p className="flex items-center gap-2">
                        <Link href={`/models/${provider.id}`} className={ROW_LINK} title={provider.name}>
                          {provider.name}
                        </Link>
                        {/* The name outranks its type: the label waits for a wide list. */}
                        <span className="hidden shrink-0 text-xs text-muted-foreground [@container(min-width:60rem)]:inline">
                          {kindLabel(provider.kind)}
                        </span>
                      </p>
                      <p
                        className={
                          isEndpoint
                            ? "mt-0.5 truncate font-mono text-xs text-muted-foreground"
                            : "mt-0.5 truncate text-[13px] text-muted-foreground"
                        }
                        title={endpointLabel(provider)}
                      >
                        {endpointLabel(provider)}
                      </p>
                      {failure ? (
                        <p className="mt-0.5 truncate text-[13px] text-destructive" title={failure}>
                          {failure}
                        </p>
                      ) : null}
                      <p className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground [@container(min-width:60rem)]:hidden">
                        <span>{kindLabel(provider.kind)}</span>
                        <span className={model ? "max-w-full truncate font-mono" : "max-w-full truncate"}>{modelText}</span>
                        {countText ? <span>{countText}</span> : null}
                        {noCredential ? <span className="font-medium text-warning">No credential</span> : null}
                        <span className="[@container(min-width:40rem)]:hidden">{relativeTime(provider.updatedAt)}</span>
                      </p>
                    </>
                  }
                  status={
                    <span className="flex items-center gap-1.5">
                      <span title={provider.lastTest ? `Tested ${relativeTime(provider.lastTest.at)}` : undefined}>
                        <Status meta={PROVIDER_STATUS[state]} />
                      </span>
                      {isEndpoint && canWrite.allowed ? (
                        // Above the row link, so testing does not open the provider.
                        <Button
                          size="icon-sm"
                          variant="ghost"
                          className="relative z-10 text-muted-foreground"
                          aria-label={`Test connection to ${provider.name}`}
                          title="Test connection"
                          loading={testingId === provider.id}
                          disabled={testing || testingId !== null}
                          onClick={() => void testOne(provider)}
                        >
                          {testingId === provider.id ? null : <Zap />}
                        </Button>
                      ) : null}
                    </span>
                  }
                  access={
                    accessControl ? <ResourceAccess ownerTeamId={provider.ownerTeamId} visibility={provider.visibility} /> : undefined
                  }
                  details={
                    <>
                      <p className={model ? "truncate font-mono text-xs" : "truncate"} title={model || undefined}>
                        {modelText}
                      </p>
                      <p className={noCredential ? "mt-0.5 truncate text-xs text-warning" : "mt-0.5 truncate text-xs text-muted-foreground"}>
                        {countText ? `${countText} · ${credential}` : credential}
                      </p>
                    </>
                  }
                  updated={relativeTime(provider.updatedAt)}
                />
              );
            })}
          </ListCard>
          <ListCount shown={visible.length} total={all.length} singular="provider" plural="providers" />
        </>
      ) : all.length === 0 ? (
        <EmptyState
          icon={<Boxes />}
          title="No model providers yet"
          description={
            canWrite.allowed || canWrite.loading
              ? "Add vLLM, LiteLLM, an API gateway or any OpenAI-compatible endpoint, the Anthropic API, or a provider your harness signs in to."
              : "A model provider is vLLM, LiteLLM, an API gateway or any OpenAI-compatible endpoint, the Anthropic API, or a provider a harness signs in to."
          }
          action={
            canWrite.allowed ? (
              <Button asChild variant="outline">
                <Link href="/models/new">
                  <Plus /> New provider
                </Link>
              </Button>
            ) : canWrite.loading ? undefined : (
              <p className="text-[13px] text-muted-foreground">{canWrite.reason("add model providers")}</p>
            )
          }
        />
      ) : (
        <EmptyState
          icon={<Boxes />}
          title="No providers match these filters"
          description={`Filtered by ${activeFilters.join(", ")}. ${plural(all.length, "provider is", "providers are")} hidden.`}
          action={
            <Button variant="outline" onClick={clearFilters}>
              Clear filters
            </Button>
          }
        />
      )}
    </div>
  );
}
