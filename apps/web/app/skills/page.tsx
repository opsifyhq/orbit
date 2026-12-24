"use client";

import { Fragment, Suspense, useEffect, useMemo, useState } from "react";
import Link from "next/link";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { BookOpen, Plus, RotateCcw, SlidersHorizontal , Sparkles} from "lucide-react";

import { useCan } from "@/components/role-gate";
import { BulkActionsBar } from "@/components/bulk-actions-bar";
import { BulkAccessDialog } from "@/components/bulk-access-dialog";
import { ImportPortableButton } from "@/components/import-portable-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Checkbox } from "@/components/ui/checkbox";
import { EmptyState } from "@/components/ui/empty-state";
import { HEADER_PRIMARY, PageHeader } from "@/components/ui/page-header";
import {
  ListCard,
  ListCount,
  ListRow,
  ListSkeleton,
  ListToolbar,
  ROW_LINK,
  SearchField,
  toggleId,
} from "@/components/ui/resource-list";
import { Segmented } from "@/components/ui/segmented";
import { Select } from "@/components/ui/select";
import { ResourceAccess } from "@/components/ui/resource-access";
import { Status, type StatusMeta } from "@/components/ui/status";
import { listAccessTeams } from "@/lib/access-teams";
import { docRoute } from "@/lib/docs";
import { cleanDescription } from "@/lib/presentation";
import { queryKeys, useSkills } from "@/lib/queries";
import {
  ACCESS_LABEL,
  DEFAULT_PARAMS,
  hasAnyFilter,
  listSkills,
  readParams,
  secondaryFilterCount,
  skillHealth,
  SORT_LABEL,
  USAGE_LABEL,
  writeParams,
  type SkillHealth,
  type SkillListParams,
  type SkillSort,
  type UsageFilter,
} from "@/lib/skill-list";
import { usageSummary, useSkillUsage, type SkillUser } from "@/lib/skill-usage";
import type { Skill } from "@/lib/types";
import { cn, relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

const HEALTH: Record<SkillHealth, StatusMeta> = {
  needs_description: { label: "Needs description", tone: "warning", shape: "alert" },
  unused: { label: "Not used", tone: "neutral", shape: "dashed" },
  ready: { label: "Ready", tone: "success", shape: "solid" },
};

function fileCount(skill: Skill): number {
  const files = skill.files;
  return files && typeof files === "object" && !Array.isArray(files) ? Object.keys(files).length : 0;
}

export default function SkillsPage() {
  // useSearchParams needs a Suspense boundary so the page can still prerender.
  return (
    <Suspense fallback={<ListSkeleton />}>
      <Skills />
    </Suspense>
  );
}

function Skills() {
  const router = useRouter();
  const pathname = usePathname();
  const searchParams = useSearchParams();
  const params = useMemo(() => readParams(searchParams), [searchParams]);
  const queryClient = useQueryClient();
  // Skills are created, imported and deleted by roles that can change agents. Changing
  // access in bulk is for roles that can change settings.
  const canWrite = useCan("agents:write");
  const canShare = useCan("settings:write");
  const canSelect = canWrite.allowed || canShare.allowed;

  const skills = useSkills();
  const usage = useSkillUsage();
  const { usersOf, isKnown } = usage;
  const accessTeams = useQuery({ queryKey: ["access-teams"], queryFn: listAccessTeams, staleTime: 60_000 });

  // The search box answers each keystroke; the URL follows shortly after, so typing
  // never waits on navigation and Back returns to the same search.
  const [query, setQuery] = useState(params.q);
  const [filtersOpen, setFiltersOpen] = useState(() => secondaryFilterCount(params) > 0);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [bulkOpen, setBulkOpen] = useState(false);

  function navigate(next: SkillListParams) {
    const search = writeParams(next);
    router.replace(search ? `${pathname}?${search}` : pathname, { scroll: false });
  }
  function update(change: Partial<SkillListParams>) {
    navigate({ ...params, q: query, ...change });
  }
  function resetFilters() {
    setQuery("");
    navigate({ ...DEFAULT_PARAMS, sort: params.sort });
  }

  useEffect(() => {
    if (query === params.q) return;
    const timer = window.setTimeout(() => navigate({ ...params, q: query }), 250);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- only the typed text schedules a write
  }, [query]);

  const live = { ...params, q: query };
  const all = useMemo(() => skills.data ?? [], [skills.data]);
  const { visible, counts } = useMemo(
    () => listSkills(all, live, usersOf, isKnown),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `live` is rebuilt from these each render
    [all, query, params.usage, params.team, params.access, params.sort, usersOf, isKnown],
  );
  // Filtering by usage before usage is known would list skills under the wrong heading.
  const usageFilterPending = params.usage !== "all" && !isKnown;
  const teamName = (id: string) => accessTeams.data?.find((team) => team.id === id)?.name ?? "the selected team";
  const secondary = secondaryFilterCount(params);

  // Bulk actions only ever touch rows that are on screen: a selection made under
  // another filter or search must not be changed or deleted unseen.
  const shown = usageFilterPending ? [] : visible;
  const selectedIds = useMemo(
    () => shown.filter((skill) => selected.has(skill.id)).map((skill) => skill.id),
    [shown, selected],
  );

  return (
    <div className="space-y-6">
      <PageHeader
        title="Skills"
        description={
          <>
            <span className="sm:hidden">Reusable SKILL.md packages agents load by description.</span>
            <span className="hidden sm:inline">
              Reusable SKILL.md packages. An agent loads a skill when its description fits the task; attach
              skills to agents or teams.
            </span>{" "}
            <Link
              href={docRoute("guide/skills")}
              className="whitespace-nowrap font-medium text-foreground underline decoration-border-strong underline-offset-4 hover:decoration-foreground"
            >
              How skills work
            </Link>
          </>
        }
        actions={
          canWrite.allowed ? (
            <div className="flex flex-wrap gap-2">
              <Button asChild variant="outline">
                <Link href="/composer?resource=skill">
                  <Sparkles /> Guided setup
                </Link>
              </Button>
              <Button asChild className={HEADER_PRIMARY}>
                <Link href="/skills/new">
                  <Plus /> New skill
                </Link>
              </Button>
              <ImportPortableButton />
            </div>
          ) : undefined
        }
      />

      {/* Filters only help once there is something to filter. */}
      <div className={cn("space-y-3", skills.isSuccess && all.length === 0 && "hidden")}>
        <ListToolbar>
          <SearchField
            value={query}
            onChange={setQuery}
            placeholder="Filter by name, slug or description"
            label="Filter skills"
          />
          <Segmented
            label="Skill usage"
            value={params.usage}
            onChange={(usageFilter: UsageFilter) => update({ usage: usageFilter })}
            options={(Object.keys(USAGE_LABEL) as UsageFilter[]).map((value) => ({
              value,
              label: USAGE_LABEL[value],
              count: skills.data && counts ? counts[value] : undefined,
            }))}
          />
          <div className="flex gap-2 md:ml-auto">
            <Button
              type="button"
              variant="outline"
              aria-expanded={filtersOpen}
              aria-controls="skill-filters"
              onClick={() => setFiltersOpen((open) => !open)}
            >
              <SlidersHorizontal /> Filters
              {secondary ? (
                <Badge variant="info" className="tabular ml-0.5 px-1.5">
                  {secondary}
                </Badge>
              ) : null}
            </Button>
            <Select
              aria-label="Sort skills"
              value={params.sort}
              onChange={(event) => update({ sort: event.target.value as SkillSort })}
              className="w-auto min-w-0 flex-1 md:flex-none"
            >
              {(Object.keys(SORT_LABEL) as SkillSort[]).map((value) => (
                <option key={value} value={value}>
                  Sort: {SORT_LABEL[value]}
                </option>
              ))}
            </Select>
          </div>
        </ListToolbar>

        {filtersOpen ? (
          <div id="skill-filters" className="flex flex-col gap-2 rounded-lg border bg-subtle p-2 sm:flex-row sm:flex-wrap sm:items-center">
            <Select
              aria-label="Filter by access team"
              value={params.team}
              onChange={(event) => update({ team: event.target.value })}
              className="sm:w-auto sm:min-w-44"
            >
              <option value="all">Any access team</option>
              <option value="none">No access team</option>
              {(accessTeams.data ?? []).map((team) => (
                <option key={team.id} value={team.id}>
                  {team.name}
                </option>
              ))}
            </Select>
            <Select
              aria-label="Filter by access"
              value={params.access}
              onChange={(event) => update({ access: event.target.value })}
              className="sm:w-auto sm:min-w-44"
            >
              <option value="all">All access</option>
              {Object.entries(ACCESS_LABEL).map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </Select>
            {hasAnyFilter(live) ? (
              <Button type="button" variant="ghost" onClick={resetFilters} className="sm:ml-auto">
                <RotateCcw /> Reset filters
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>

      {usage.isError && !isKnown ? (
        <Callout
          tone="warning"
          title="Usage could not be loaded"
          action={
            <Button size="sm" variant="outline" onClick={usage.refetch} loading={usage.isRefetching}>
              Try again
            </Button>
          }
        >
          Which agents and teams use each skill is unknown until it loads, so In use and Not
          used cannot be shown.
        </Callout>
      ) : usage.partial ? (
        <Callout tone="info" title="Not every agent was checked">
          {usage.partial} Others may use a skill too, so In use and Not used cannot be shown.
        </Callout>
      ) : null}

      {selectedIds.length && canSelect ? (
        <BulkActionsBar
          resource="skills"
          selectedIds={selectedIds}
          allShownSelected={selectedIds.length === shown.length}
          onToggleAllShown={(checked) =>
            setSelected(
              checked
                ? new Set([...selected, ...shown.map((skill) => skill.id)])
                : new Set([...selected].filter((id) => !shown.some((skill) => skill.id === id))),
            )
          }
          onChangeAccess={() => setBulkOpen(true)}
          onSucceeded={(ids) => {
            setSelected((current) => {
              const next = new Set(current);
              ids.forEach((id) => next.delete(id));
              return next;
            });
            void queryClient.invalidateQueries({ queryKey: queryKeys.skills });
          }}
          onClear={() => setSelected(new Set())}
        />
      ) : null}

      <BulkAccessDialog
        open={bulkOpen}
        onOpenChange={setBulkOpen}
        resource="skills"
        ids={selectedIds}
        onDone={() => {
          setSelected(new Set());
          void queryClient.invalidateQueries({ queryKey: queryKeys.skills });
        }}
      />

      {skills.isLoading || (usageFilterPending && usage.isLoading) ? (
        <ListSkeleton />
      ) : skills.isError ? (
        <Callout
          tone="danger"
          title="Skills could not be loaded"
          action={
            <Button size="sm" variant="outline" onClick={() => void skills.refetch()} loading={skills.isFetching}>
              Try again
            </Button>
          }
        >
          {errorMessage(skills.error)}
        </Callout>
      ) : usageFilterPending ? null : visible.length ? (
        <>
          <ListCard columns={["Skill", "Status", "Used by", "Updated"]} accessColumn="Team & access" selectable={canSelect}>
            {visible.map((skill) => {
              const users = usersOf(skill.slug);
              const description = cleanDescription(skill.description);
              const files = fileCount(skill);
              const health = HEALTH[skillHealth(description, users.length, isKnown)];
              return (
                <ListRow
                  key={skill.id}
                  checkbox={
                    canSelect ? (
                      <Checkbox
                        data-target="lg"
                        aria-label={`Select ${skill.name}`}
                        checked={selected.has(skill.id)}
                        onChange={(event) => setSelected((current) => toggleId(current, skill.id, event.target.checked))}
                      />
                    ) : undefined
                  }
                  name={
                    <>
                      <p className="flex items-center gap-2">
                        <Link href={`/skills/${skill.id}`} className={ROW_LINK}>
                          {skill.name}
                        </Link>
                        {skill.version > 1 ? (
                          <span className="tabular shrink-0 text-xs text-muted-foreground">v{skill.version}</span>
                        ) : null}
                      </p>
                      {description ? (
                        <p className="mt-0.5 line-clamp-1 text-[13px] text-muted-foreground">
                          {description}
                        </p>
                      ) : (
                        <p className="mt-0.5 text-[13px] text-warning">
                          No description, so agents never pick this skill.
                        </p>
                      )}
                      <p className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
                        <span className="font-mono">{skill.slug}</span>
                        {files ? <span>{files === 1 ? "1 file" : `${files} files`}</span> : null}
                        <span className="[@container(min-width:60rem)]:hidden">
                          {isKnown ? usageSummary(users) : "Usage unknown"}
                        </span>
                        <span className="[@container(min-width:40rem)]:hidden">{relativeTime(skill.updatedAt)}</span>
                      </p>
                    </>
                  }
                  status={
                    <>
                      <span className="[@container(min-width:40rem)]:hidden">
                        <Status meta={health} hideLabel />
                      </span>
                      <span className="hidden [@container(min-width:40rem)]:inline">
                        <Status meta={health} />
                      </span>
                    </>
                  }
                  access={<ResourceAccess ownerTeamId={skill.ownerTeamId} visibility={skill.visibility} />}
                  details={<UsedBy users={users} known={isKnown} />}
                  updated={relativeTime(skill.updatedAt)}
                />
              );
            })}
          </ListCard>
          <ListCount shown={visible.length} total={all.length} singular="skill" plural="skills" />
        </>
      ) : all.length === 0 ? (
        <EmptyState
          icon={<BookOpen />}
          title="No skills yet"
          description={
            canWrite.allowed || canWrite.loading
              ? "Write a SKILL.md or import one, then attach it to agents or teams. ORBIT copies attached skills into each harness's skills folder: .pi/skills for Pi, .opencode/skills for OpenCode."
              : "A skill is a SKILL.md attached to agents or teams. ORBIT copies attached skills into each harness's skills folder."
          }
          action={
            !canWrite.allowed ? (
              canWrite.loading ? undefined : (
                <p className="text-[13px] text-muted-foreground">{canWrite.reason("create skills")}</p>
              )
            ) : (
            <div className="flex flex-wrap justify-center gap-2">
              <ImportPortableButton label="Import SKILL.md" />
              <Button asChild variant="outline">
                <Link href="/skills/new">
                  <Plus /> New skill
                </Link>
              </Button>
            </div>
            )
          }
        />
      ) : (
        <EmptyState
          icon={<BookOpen />}
          title={query.trim() ? `No skills match “${query.trim()}”` : "No skills in this view"}
          description={`${describeFilters(live, teamName)} Reset the filters to see all ${all.length} skills.`}
          action={
            <Button variant="outline" onClick={resetFilters}>
              <RotateCcw /> Reset filters
            </Button>
          }
        />
      )}
    </div>
  );
}

/** "Filtered by: Not used, team QA, Private." */
function describeFilters(params: SkillListParams, teamName: (id: string) => string): string {
  const parts = [
    params.q.trim() ? `“${params.q.trim()}”` : null,
    params.usage !== "all" ? USAGE_LABEL[params.usage] : null,
    params.team === "none" ? "no access team" : params.team !== "all" ? `access team ${teamName(params.team)}` : null,
    params.access !== "all" ? `${ACCESS_LABEL[params.access]} access` : null,
  ].filter(Boolean);
  return parts.length ? `Filtered by ${parts.join(", ")}.` : "";
}

/** The Used by cell: links to the first users, the rest counted. */
function UsedBy({ users, known }: { users: SkillUser[]; known: boolean }) {
  if (!known) return <p className="text-muted-foreground">Usage unknown</p>;
  if (!users.length) return <p className="text-muted-foreground">Not used</p>;
  const first = users.slice(0, 2);
  const rest = users.length - first.length;
  return (
    <>
      <p className="truncate">
        {first.map((user, index) => (
          <Fragment key={`${user.kind}-${user.id}`}>
            <Link
              href={user.href}
              className="relative z-10 rounded-sm underline-offset-4 hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring"
            >
              {user.name}
            </Link>
            {index < first.length - 1 ? ", " : null}
          </Fragment>
        ))}
        {rest ? (
          <span className="text-muted-foreground" title={users.slice(2).map((user) => user.name).join(", ")}>
            {" "}
            +{rest} more
          </span>
        ) : null}
      </p>
      <p className="mt-0.5 truncate text-xs text-muted-foreground">{usageSummary(users)}</p>
    </>
  );
}
