"use client";

import { useCan } from "@/components/role-gate";
import { LoadFailure } from "@/components/load-failure";
import { useMemo, useState } from "react";
import Link from "next/link";
import { useParams, useRouter } from "next/navigation";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Bot, ChevronRight, Download, Ellipsis, FileText, Pencil, Trash2, Workflow } from "lucide-react";
import { toast } from "sonner";

import { PendingChanges } from "@/components/changes/pending-changes";
import { VersionHistory } from "@/components/changes/version-history";
import { exportResource } from "@/components/export-resource-button";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { useResourceTitle } from "@/components/shell/use-resource-title";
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
import { LoadError } from "@/components/ui/load-error";
import { Markdown } from "@/components/ui/markdown";
import { PageHeader } from "@/components/ui/page-header";
import { Segmented } from "@/components/ui/segmented";
import { Skeleton } from "@/components/ui/skeleton";
import { cleanDescription } from "@/lib/presentation";
import { useSkillVersions } from "@/lib/changes";
import { queryKeys, useSkill } from "@/lib/queries";
import { ACCESS_LABEL } from "@/lib/agent-list";
import { parseSkill } from "@/lib/skill-md";
import { deleteSkill } from "@/lib/skills";
import { useSkillUsage, type SkillUser } from "@/lib/skill-usage";
import { deleteFailureMessage, deleteQuestion, stillUsedMessage } from "@/lib/delete-impact";
import { SelfLearningProposals } from "@/components/self-learning-proposals";
import { cn, formatDateTime, plural, relativeTime, titleCase } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

const USER_ICON: Record<SkillUser["kind"], React.ReactNode> = {
  agent: <Bot className="h-4 w-4" />,
  team: <Workflow className="h-4 w-4" />,
};
const USER_LABEL: Record<SkillUser["kind"], string> = {
  agent: "Agent",
  team: "Agent team",
};

function bundled(files: unknown): Array<{ path: string; content: string }> {
  if (!files || typeof files !== "object" || Array.isArray(files)) return [];
  return Object.entries(files as Record<string, unknown>)
    .map(([path, content]) => ({ path, content: typeof content === "string" ? content : JSON.stringify(content, null, 2) }))
    .sort((a, b) => a.path.localeCompare(b.path));
}

export default function SkillPage() {
  const params = useParams<{ id: string }>();
  const skillId = params.id;
  const router = useRouter();
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const skill = useSkill(skillId);
  useResourceTitle(skill.data?.name, "Skills");
  const canWrite = useCan("agents:write", skill.data?.canManage);
  // Somebody who may use the skill but not change it proposes the change instead.
  const canPropose = canWrite.notMine && skill.data?.canUse === true;
  const versions = useSkillVersions(skillId);
  const usage = useSkillUsage();
  const { usersOf, isLoading: usageLoading, isKnown: usageKnown } = usage;
  const [view, setView] = useState<"rendered" | "source">("rendered");
  const [openFile, setOpenFile] = useState<string | null>(null);

  const remove = useMutation({
    mutationFn: () => deleteSkill(skillId),
    onSuccess: async () => {
      toast.success("Skill deleted");
      await queryClient.invalidateQueries({ queryKey: queryKeys.skills });
      router.push("/skills");
    },
    onError: (error) => toast.error(deleteFailureMessage("skill", error, errorMessage(error))),
  });

  const doc = useMemo(() => (skill.data ? parseSkill(skill.data.content) : null), [skill.data]);

  if (skill.isLoading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-96 rounded-xl" />
      </div>
    );
  }
  if (!skill.data || !doc) {
    return (
      <LoadFailure
        noun="skill"
        error={skill.error}
        back={{ href: "/skills", label: "Back to skills" }}
        onRetry={() => void skill.refetch()}
        retrying={skill.isFetching}
      />
    );
  }

  const data = skill.data;
  const users = usersOf(data.slug);
  const files = bundled(data.files);
  const description = cleanDescription(data.description);
  const nameDrift = doc.name !== data.slug;
  const descriptionDrift = (doc.description || "") !== (data.description || "").replace(/\s+/g, " ").trim();

  async function confirmDelete() {
    // The API refuses this delete; say so now instead of after a confirmation.
    if (users.length) {
      toast.error(
        stillUsedMessage("skill", users.map((user) => `${user.kind === "agent" ? "agent" : "agent team"} ${user.name}`)),
      );
      return;
    }
    const confirmed = await confirm({
      title: `Delete ${data.name}?`,
      description: deleteQuestion("skill", usageKnown),
      confirmLabel: "Delete skill",
      destructive: true,
    });
    if (confirmed) remove.mutate();
  }

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: "/skills", label: "Skills" }}
        title={data.name}
        description={description || undefined}
        meta={
          <>
            <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs">{data.slug}</code>
            <Badge variant="outline">Version {data.version}</Badge>
            <span className="text-[13px] text-muted-foreground">Updated {relativeTime(data.updatedAt)}</span>
          </>
        }
        actions={
          <>
            {canWrite.allowed || canPropose ? (
              <Button asChild variant="outline">
                <Link href={`/skills/${data.id}/edit`}>
                  <Pencil /> {canWrite.allowed ? "Edit" : "Propose a change"}
                </Link>
              </Button>
            ) : null}
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="outline" size="icon" aria-label="More actions">
                  <Ellipsis />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuItem onSelect={() => void exportResource("skills", data.id, data.name, "markdown")}>
                  <Download /> Export SKILL.md
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => void exportResource("skills", data.id, data.name)}>
                  <Download /> Export with files (YAML)
                </DropdownMenuItem>
                {canWrite.allowed ? (
                  <>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem destructive onSelect={() => void confirmDelete()}>
                      <Trash2 /> Delete skill
                    </DropdownMenuItem>
                  </>
                ) : null}
              </DropdownMenuContent>
            </DropdownMenu>
          </>
        }
      />

      <PendingChanges resource="skill" id={data.id} />

      {!description ? (
        <Callout tone="warning" title="No description" action={canWrite.allowed ? <Button asChild size="sm" variant="outline"><Link href={`/skills/${data.id}/edit`}>Add one</Link></Button> : undefined}>
          Agents read the description to decide when to load a skill, so without one this skill is rarely used.
        </Callout>
      ) : null}
      {nameDrift || descriptionDrift ? (
        <Callout
          tone="warning"
          title="SKILL.md does not match this page"
          action={canWrite.allowed ? <Button asChild size="sm" variant="outline"><Link href={`/skills/${data.id}/edit`}>Edit and save</Link></Button> : undefined}
        >
          {nameDrift ? (
            <>
              Agents see the name <code className="font-mono text-xs">{doc.name || "(none)"}</code> instead of{" "}
              <code className="font-mono text-xs">{data.slug}</code>.{" "}
            </>
          ) : null}
          {descriptionDrift ? "The description in SKILL.md differs from the one shown here. " : null}
          Saving it once in the editor writes the name and description into SKILL.md.
        </Callout>
      ) : null}

      <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_20rem] lg:items-start [&>*]:min-w-0">
        <div className="space-y-6">
          <Card>
            <CardHeader className="flex-row flex-wrap items-center justify-between gap-2 space-y-0">
              <CardTitle>Instructions</CardTitle>
              <Segmented
                label="Instructions view"
                size="sm"
                value={view}
                onChange={setView}
                options={[
                  { value: "rendered", label: "Formatted" },
                  { value: "source", label: "SKILL.md" },
                ]}
              />
            </CardHeader>
            <CardContent>
              {view === "rendered" ? (
                doc.body.trim() ? (
                  <Markdown>{doc.body}</Markdown>
                ) : (
                  <p className="text-sm text-muted-foreground">No instructions written.</p>
                )
              ) : (
                <pre className="code-block max-h-[60vh] whitespace-pre-wrap break-words">{data.content}</pre>
              )}
            </CardContent>
          </Card>

          <Card>
            <CardHeader>
              <CardTitle>Bundled files</CardTitle>
              <p className="text-[13px] text-muted-foreground">Copied next to SKILL.md; scripts are made executable.</p>
            </CardHeader>
            <CardContent>
              {files.length ? (
                <ul className="divide-y rounded-lg border">
                  {files.map((file) => {
                    const open = openFile === file.path;
                    return (
                      <li key={file.path}>
                        <button
                          type="button"
                          aria-expanded={open}
                          onClick={() => setOpenFile(open ? null : file.path)}
                          className="flex w-full items-center gap-2 px-3 py-2 text-left hover:bg-muted/50"
                        >
                          <ChevronRight className={cn("h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform", open && "rotate-90")} />
                          <FileText className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                          <span className="min-w-0 flex-1 truncate font-mono text-xs">{file.path}</span>
                          <span className="tabular shrink-0 text-xs text-muted-foreground">
                            {plural(file.content.split("\n").length, "line")}
                          </span>
                        </button>
                        {open ? (
                          <pre className="code-block mx-3 mb-3 max-h-80 whitespace-pre-wrap break-words">{file.content}</pre>
                        ) : null}
                      </li>
                    );
                  })}
                </ul>
              ) : (
                <p className="text-[13px] text-muted-foreground">None. The skill is just its SKILL.md.</p>
              )}
            </CardContent>
          </Card>

          <section aria-labelledby="skill-versions" className="space-y-3">
            <h2 id="skill-versions" className="font-display text-lg">
              Versions
            </h2>
            <SelfLearningProposals resourceType="skill" resourceId={skillId} />
            {versions.isLoadingError ? (
              <LoadError title="The versions could not be loaded" query={versions} />
            ) : (
              <VersionHistory
                resource="skill"
                resourceId={data.id}
                currentVersion={data.version}
                versions={versions.data ?? []}
                loading={versions.isLoading}
                canRestore={canWrite.allowed}
                canPropose={canPropose}
              />
            )}
          </section>
        </div>

        <div className="space-y-6">
          <Card>
            <CardHeader>
              <CardTitle>Used by</CardTitle>
            </CardHeader>
            <CardContent>
              {usageLoading ? (
                <Skeleton className="h-16" />
              ) : users.length ? (
                <ul className="-mx-2 space-y-0.5">
                  {users.map((user) => (
                    <li key={`${user.kind}-${user.id}`}>
                      <Link
                        href={user.href}
                        className="flex items-center gap-2.5 rounded-md px-2 py-1.5 text-sm hover:bg-muted/60"
                      >
                        <span className="text-muted-foreground">{USER_ICON[user.kind]}</span>
                        <span className="min-w-0 flex-1 truncate font-medium">{user.name}</span>
                        <span className="shrink-0 text-xs text-muted-foreground">{USER_LABEL[user.kind]}</span>
                      </Link>
                    </li>
                  ))}
                </ul>
              ) : !usageKnown ? (
                <div className="space-y-2 text-[13px] text-muted-foreground">
                  <p>
                    {usage.partial
                      ? "None of the agents that were loaded uses it. There are more agents."
                      : "Where it is used could not be loaded."}
                  </p>
                  {usage.isError ? (
                    <Button size="sm" variant="outline" onClick={usage.refetch} loading={usage.isRefetching}>
                      Try again
                    </Button>
                  ) : null}
                </div>
              ) : (
                <p className="text-[13px] text-muted-foreground">
                  Nothing uses it yet. Attach it in an agent&apos;s{" "}
                  <span className="font-medium text-foreground">Connectors and skills</span> or a team&apos;s Skills.
                </p>
              )}
            </CardContent>
          </Card>

          <Card>
            <CardHeader>
              <CardTitle>Details</CardTitle>
            </CardHeader>
            <CardContent>
              <DescriptionList
                items={[
                  { label: "Slug", value: data.slug, mono: true },
                  {
                    label: "Folders",
                    value: (
                      <span className="block space-y-0.5">
                        <span className="block">.opencode/skills/{data.slug}</span>
                        <span className="block">.pi/skills/{data.slug}</span>
                      </span>
                    ),
                    mono: true,
                  },
                  { label: "Version", value: data.version },
                  { label: "Visibility", value: ACCESS_LABEL[data.visibility] ?? titleCase(data.visibility) },
                  { label: "Created", value: formatDateTime(data.createdAt) },
                  { label: "Updated", value: formatDateTime(data.updatedAt) },
                ]}
              />
            </CardContent>
          </Card>
        </div>
      </div>
    </div>
  );
}
