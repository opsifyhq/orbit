"use client";

import { useUnsavedChanges } from "@/lib/use-unsaved-changes";
import { createContext, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import Link from "next/link";
import { FilePlus2, FileText, Trash2, Upload } from "lucide-react";
import { toast } from "sonner";

import {
  OrganizationVisibilityNote,
  useAccessControlAvailable,
  withoutAccessStep,
} from "@/components/access-control-available";
import {
  ResourceAccessFields,
  type ResourceAccessHandle,
  type ResourceSubmit,
} from "@/components/resource-access-fields";
import {
  SectionCard,
  SectionPills,
  SectionRail,
  sectionNeighbours,
  type NavSection,
} from "@/components/ui/section-nav";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Disclosure } from "@/components/ui/disclosure";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Markdown } from "@/components/ui/markdown";
import { Segmented } from "@/components/ui/segmented";
import { Textarea } from "@/components/ui/textarea";
import { RequiredToolsPicker } from "@/components/required-tools-picker";
import {
  MAX_FILES,
  SCRIPT_EXTENSIONS,
  composeSkill,
  filePathError,
  mergeFiles,
  parseSkill,
  slugError,
  slugify,
  type BundledFile,
} from "@/lib/skill-md";
import type { Skill } from "@/lib/types";
import { cn, plural } from "@/lib/utils";

type SectionId = "identity" | "instructions" | "files" | "tools" | "access-control";

const SECTION_TITLES: Record<SectionId, string> = {
  identity: "Identity",
  instructions: "Instructions",
  files: "Bundled files",
  tools: "Required tools",
  "access-control": "Access control",
};
const SECTION_ORDER: SectionId[] = ["identity", "instructions", "files", "tools", "access-control"];
/** Hashes from before the sections were named after their titles still open them. */
const SECTION_ALIASES: Record<string, SectionId> = { sharing: "access-control" };
const sectionFromHash = (value: string): SectionId | null =>
  (SECTION_ORDER as string[]).includes(value) ? (value as SectionId) : (SECTION_ALIASES[value] ?? null);

/** Shown as a placeholder only: an untouched form has no instructions yet. */
const BODY_PLACEHOLDER = `# Instructions

Describe, step by step, how the agent should do this task. Mention any bundled files by
their path, for example scripts/run.sh.`;

export interface SkillInput {
  name: string;
  slug: string;
  description: string;
  content: string;
  files: Record<string, string>;
  /** Command-line tools a worker must have to use the skill (ADR 0018). */
  requiredTools: string[];
}

interface Draft {
  name: string;
  slug: string;
  description: string;
  body: string;
  /** Frontmatter keys other than name and description, verbatim. */
  extra: string;
  files: BundledFile[];
  requiredTools: string[];
}

function draftFrom(skill?: Skill, initial?: Draft): Draft {
  if (!skill && initial) return initial;
  if (!skill) return { name: "", slug: "", description: "", body: "", extra: "", files: [], requiredTools: [] };
  const doc = parseSkill(skill.content);
  const files = skill.files && typeof skill.files === "object" && !Array.isArray(skill.files)
    ? Object.entries(skill.files as Record<string, unknown>).map(([path, content]) => ({
        path,
        content: typeof content === "string" ? content : JSON.stringify(content),
      }))
    : [];
  return {
    name: skill.name,
    slug: skill.slug,
    description: skill.description || doc.description,
    body: doc.body,
    extra: doc.extra.join("\n"),
    files: files.sort((a, b) => a.path.localeCompare(b.path)),
    requiredTools: skill.requiredTools ?? [],
  };
}

interface Issue {
  section: SectionId;
  message: string;
}

const sizeLabel = (text: string) => {
  const bytes = new TextEncoder().encode(text).length;
  return bytes < 1024 ? `${bytes} B` : `${(bytes / 1024).toFixed(1)} KB`;
};

/**
 * The sections this form has. Access control is left out when the license leaves nothing
 * to choose in it; the last section then says who can see the item (phones).
 */
const SectionOrderContext = createContext<{ order: SectionId[]; accessNote: boolean }>({
  order: SECTION_ORDER,
  accessNote: false,
});

function FormSection({
  id,
  active,
  go,
  description,
  keepMounted,
  children,
}: {
  id: SectionId;
  active: SectionId;
  go: (id: SectionId) => void;
  description: string;
  /** Hide instead of unmounting, for a section whose own state Save still reads. */
  keepMounted?: boolean;
  children: ReactNode;
}) {
  const { order, accessNote } = useContext(SectionOrderContext);
  return (
    <SectionCard
      id={id}
      active={active}
      title={SECTION_TITLES[id]}
      description={description}
      onGo={go}
      keepMounted={keepMounted}
      {...sectionNeighbours(order, SECTION_TITLES, id)}
    >
      {children}
      {accessNote && order[order.length - 1] === id ? <OrganizationVisibilityNote className="lg:hidden" /> : null}
    </SectionCard>
  );
}

/** Read an uploaded file as UTF-8 text; null when it is binary. */
async function readText(file: File): Promise<string | null> {
  const buffer = await file.arrayBuffer();
  try {
    const text = new TextDecoder("utf-8", { fatal: true }).decode(buffer);
    return text.includes("\u0000") ? null : text;
  } catch {
    return null;
  }
}

/**
 * Skill Studio: the same one-section-at-a-time form as Agent and Team Studio. Name,
 * slug and description are fields, and Save writes them into the SKILL.md frontmatter,
 * so what agents read always matches what the list shows. Bundled files are a real
 * file list instead of JSON.
 */
export function SkillForm({
  skill,
  initial,
  submitLabel,
  submitting,
  onSubmit,
  cancelHref,
  serverIssues = [],
  onPropose,
  proposalOnly = false,
}: {
  skill?: Skill;
  /** Prefill from the guided composer without saving; still reviewed and saved normally. */
  initial?: { name: string; description: string; content: string; requiredTools?: string[] };
  submitLabel: string;
  submitting?: boolean;
  onSubmit: ResourceSubmit<SkillInput>;
  cancelHref: string;
  /** Validation details from the last failed save (`path` + `message`). */
  serverIssues?: Array<{ path: string; message: string }>;
  /** Offers "Propose for review" next to Save: the change waits for a reviewer instead. */
  onPropose?: ResourceSubmit<SkillInput>;
  /** For someone who may only propose: without access, which a proposal cannot change. */
  proposalOnly?: boolean;
}) {
  const editing = Boolean(skill);
  const [draft, setDraft] = useState<Draft>(() =>
    draftFrom(skill, skill || !initial ? undefined : {
      name: initial.name,
      slug: slugify(initial.name),
      description: initial.description,
      body: initial.content,
      extra: "",
      files: [],
      requiredTools: initial.requiredTools ?? [],
    }),
  );
  const [accessDirty, setAccessDirty] = useState(false);
  useUnsavedChanges({ draft, accessDirty });
  const [slugTouched, setSlugTouched] = useState(editing);
  const [selectedFile, setSelectedFile] = useState(0);
  const [bodyView, setBodyView] = useState<"write" | "preview">("write");
  const accessRef = useRef<ResourceAccessHandle>(null);
  const uploadRef = useRef<HTMLInputElement>(null);
  // Reading an upload takes a while, and the form can be edited in that time.
  const latestFiles = useRef(draft.files);
  latestFiles.current = draft.files;
  const set = <K extends keyof Draft>(key: K, value: Draft[K]) => setDraft((current) => ({ ...current, [key]: value }));

  // What the stored SKILL.md said, to explain a save that brings it back in line.
  const stored = useMemo(() => (skill ? parseSkill(skill.content) : null), [skill]);

  const setFile = (index: number, patch: Partial<BundledFile>) =>
    setDraft((current) => ({
      ...current,
      files: current.files.map((file, i) => (i === index ? { ...file, ...patch } : file)),
    }));
  const removeFile = (index: number) => {
    setDraft((current) => ({ ...current, files: current.files.filter((_, i) => i !== index) }));
    setSelectedFile((current) => Math.max(0, current >= index ? current - 1 : current));
  };
  function addFile(path = "", content = "") {
    setDraft((current) => ({ ...current, files: [...current.files, { path, content }] }));
    setSelectedFile(draft.files.length);
  }
  async function upload(list: FileList | null) {
    if (!list?.length) return;
    const read: BundledFile[] = [];
    const refused: string[] = [];
    for (const file of Array.from(list)) {
      const text = await readText(file);
      if (text === null) refused.push(file.name);
      else read.push({ path: file.name, content: text });
    }
    if (read.length) {
      const files = mergeFiles(latestFiles.current, read);
      set("files", files);
      setSelectedFile(files.findIndex((file) => file.path === read[read.length - 1].path));
    }
    if (refused.length) {
      toast.error(`${refused.join(", ")} ${refused.length === 1 ? "is not a text file" : "are not text files"}. Only text files can be bundled.`);
    }
    if (uploadRef.current) uploadRef.current.value = "";
  }

  // ------------------------------------------------------------------ validation
  const issues: Issue[] = [];
  const nameProblem = !draft.name.trim()
    ? "Enter a name."
    : draft.name.trim().length > 120
      ? "Keep the name to 120 characters."
      : null;
  if (nameProblem) issues.push({ section: "identity", message: nameProblem });
  if (!editing) {
    const problem = slugError(draft.slug);
    if (problem) issues.push({ section: "identity", message: problem });
  }
  if (!draft.body.trim()) issues.push({ section: "instructions", message: "Write the instructions." });
  if (/^---\s*$/m.test(draft.extra)) issues.push({ section: "instructions", message: "Extra frontmatter cannot contain a --- line." });
  if (draft.files.length > MAX_FILES) issues.push({ section: "files", message: `A skill can bundle at most ${MAX_FILES} files.` });
  const pathCounts = new Map<string, number>();
  for (const file of draft.files) pathCounts.set(file.path, (pathCounts.get(file.path) ?? 0) + 1);
  const fileError = (file: BundledFile) =>
    filePathError(file.path) ?? ((pathCounts.get(file.path) ?? 0) > 1 ? "Another file has this path." : null);
  const badFiles = draft.files.filter((file) => fileError(file));
  if (badFiles.length) {
    issues.push({ section: "files", message: `Fix the path of ${badFiles.map((file) => file.path || "an unnamed file").join(", ")}.` });
  }
  const sectionOfPath = (path: string): SectionId =>
    path.startsWith("files")
      ? "files"
      : path === "content"
        ? "instructions"
        : path.startsWith("sharing")
          ? "access-control"
          : path.startsWith("requiredTools")
            ? "tools"
            : "identity";
  for (const issue of serverIssues) issues.push({ section: sectionOfPath(issue.path), message: issue.message });

  const [showIssues, setShowIssues] = useState(false);
  useEffect(() => {
    if (serverIssues.length) setShowIssues(true);
  }, [serverIssues]);
  const nameError = showIssues && nameProblem ? nameProblem : undefined;
  const issueCount = (id: SectionId) => (showIssues ? issues.filter((issue) => issue.section === id).length : 0);

  // ------------------------------------------------------------------ sections
  const [active, setActive] = useState<SectionId>("identity");
  const [focusRequest, setFocusRequest] = useState(0);
  // Team and private access are licensed. Without the license the section would hold one
  // sentence, so it is not a step; one line by the save button says who can see the skill.
  const access = useAccessControlAvailable();
  const accessNote = !proposalOnly && !access.loading && !access.available;
  const order = withoutAccessStep(SECTION_ORDER, "access-control", access.available && !proposalOnly);
  useEffect(() => {
    if ((accessNote || proposalOnly) && active === "access-control") setActive(SECTION_ORDER[0]);
  }, [accessNote, proposalOnly, active]);
  useEffect(() => {
    const sync = () => {
      const fromHash = sectionFromHash(window.location.hash.replace(/^#/, ""));
      if (fromHash) setActive(fromHash);
    };
    sync();
    window.addEventListener("hashchange", sync);
    return () => window.removeEventListener("hashchange", sync);
  }, []);
  useEffect(() => {
    if (!focusRequest) return;
    const node = document.getElementById(`section-${active}`);
    node?.scrollIntoView({ block: "start" });
    node?.querySelector<HTMLElement>("input:not([type=hidden]):not(:disabled), textarea, select")?.focus({ preventScroll: true });
  }, [focusRequest, active]);
  function go(id: SectionId) {
    setActive(id);
    setFocusRequest((count) => count + 1);
    window.history.replaceState(null, "", `#${id}`);
  }

  async function submit(target: ResourceSubmit<SkillInput> = onSubmit) {
    const local = issues.filter((issue) => !serverIssues.some((server) => server.message === issue.message));
    if (local.length) {
      setShowIssues(true);
      go(local[0].section);
      return;
    }
    const extra = draft.extra.split(/\r?\n/).filter((line, i, all) => line.trim() !== "" || (i > 0 && i < all.length - 1));
    // Read now: leaving during the save empties the ref, and the choice would be lost without a word.
    const accessHandle = accessRef.current;
    const commitAccess = async (id?: string) => (await accessHandle?.save(id)) ?? true;
    await target(
      {
        name: draft.name.trim(),
        slug: draft.slug.trim(),
        description: draft.description.replace(/\s+/g, " ").trim(),
        content: composeSkill({ slug: draft.slug.trim(), description: draft.description, body: draft.body, extra }),
        files: Object.fromEntries(draft.files.map((file) => [file.path, file.content])),
        requiredTools: draft.requiredTools,
      },
      commitAccess,
    );
  }

  // ------------------------------------------------------------------ summaries
  const summary: Record<SectionId, { value: string; missing?: boolean }> = {
    identity: {
      value: draft.name.trim() ? (draft.description.trim() ? draft.name.trim() : `${draft.name.trim()} · no description`) : "Name not set",
      missing: !draft.name.trim() || !draft.description.trim(),
    },
    instructions: {
      value: draft.body.trim() ? `${draft.body.trim().split(/\s+/).length} words` : "Not written",
      missing: !draft.body.trim(),
    },
    files: { value: draft.files.length ? plural(draft.files.length, "file") : "None" },
    tools: { value: draft.requiredTools.length ? draft.requiredTools.join(", ") : "None" },
    "access-control": { value: editing ? "Who can see and use it" : "Saved with the skill" },
  };

  const navSections: NavSection<SectionId>[] = order.map((id) => ({
    id,
    title: SECTION_TITLES[id],
    value: summary[id].value,
    missing: summary[id].missing,
    problems: issueCount(id),
  }));
  const sectionNav = (
    <SectionRail label="Skill sections" sections={navSections} active={active} onGo={go} wrapValues />
  );

  const sectionIssues = (id: SectionId) =>
    showIssues && issues.some((issue) => issue.section === id) ? (
      <Callout tone="danger" title="Fix before saving">
        <ul className="list-disc space-y-0.5 pl-4">
          {issues
            .filter((issue) => issue.section === id)
            .map((issue) => (
              <li key={issue.message}>{issue.message}</li>
            ))}
        </ul>
      </Callout>
    ) : null;

  const extraLines = draft.extra.trim() ? draft.extra.trim().split(/\n/).length : 0;
  const current = draft.files[selectedFile];
  // A file just added has no path yet: say so only once something is typed or Save is tried.
  const currentError = current && (current.path || showIssues) ? fileError(current) : null;
  const renamed = stored && stored.name && stored.name !== draft.slug;
  const describedDifferently = stored && stored.description && stored.description !== draft.description.replace(/\s+/g, " ").trim();

  const proposeButton = (className?: string) =>
    onPropose ? (
      <Button
        type="button"
        variant="outline"
        onClick={() => void submit(onPropose)}
        disabled={submitting}
        className={className}
      >
        <span>Propose<span className="hidden sm:inline"> for review</span></span>
      </Button>
    ) : null;

  return (
    <SectionOrderContext.Provider value={{ order, accessNote }}>
    <div className="pb-24 lg:pb-0">
      {/* Phones and tablets: the sections as a scrollable row of steps. */}
      <SectionPills label="Skill sections" sections={navSections} active={active} onGo={go} className="mb-4" />

      <div className="grid gap-6 lg:grid-cols-[15rem_minmax(0,1fr)] lg:items-start">
        <aside className="hidden lg:sticky lg:top-6 lg:block">
          {sectionNav}
          <div className="mt-4 space-y-2 border-t pt-4">
            {showIssues && issues.length ? (
              <p className="text-[13px] text-destructive" role="status">
                {issues.length} {issues.length === 1 ? "issue needs" : "issues need"} fixing.
              </p>
            ) : null}
            <Button onClick={() => void submit()} loading={submitting} size="lg" className="w-full">
              {submitLabel}
            </Button>
            {proposeButton("w-full")}
            <Button asChild variant="ghost" className="w-full">
              <Link href={cancelHref}>Cancel</Link>
            </Button>
            {accessNote ? <OrganizationVisibilityNote /> : null}
          </div>
        </aside>

        <div className="min-w-0 max-w-3xl space-y-5">
          <FormSection id="identity" active={active} go={go} description="How people and agents recognize the skill.">
            {sectionIssues("identity")}
            <div className="grid gap-4 sm:grid-cols-2">
              <Field label="Name" htmlFor="skill-name" hint="Shown in lists and pickers." error={nameError}>
                <Input
                  id="skill-name"
                  value={draft.name}
                  onChange={(event) => {
                    const name = event.target.value;
                    setDraft((current) => ({ ...current, name, slug: slugTouched ? current.slug : slugify(name) }));
                  }}
                  placeholder="For example: Release notes writer"
                />
              </Field>
              <Field
                label="Slug"
                htmlFor="skill-slug"
                hint={
                  editing
                    ? "Fixed after creation: agents and teams refer to the skill by it."
                    : "The skill's folder and its name in SKILL.md. Agents and teams refer to it by this."
                }
                error={!editing && showIssues ? slugError(draft.slug) : undefined}
              >
                <Input
                  id="skill-slug"
                  className="font-mono"
                  value={draft.slug}
                  disabled={editing}
                  onChange={(event) => {
                    setSlugTouched(true);
                    set("slug", event.target.value);
                  }}
                  placeholder="For example: release-notes-writer"
                  spellCheck={false}
                  autoComplete="off"
                />
              </Field>
            </div>
            <Field
              label={
                <>
                  Description
                  <span className="ml-1.5 font-normal text-muted-foreground">Recommended</span>
                </>
              }
              htmlFor="skill-description"
              hint="Not required, but agents read it to decide when to load the skill. Say what it does and when to use it."
            >
              <Textarea
                id="skill-description"
                className="min-h-[72px]"
                value={draft.description}
                onChange={(event) => set("description", event.target.value)}
              />
            </Field>
            {draft.name.trim() && !draft.description.trim() ? (
              <Callout tone="warning" title="Add a description">
                Without one, agents cannot tell when this skill is useful, so they rarely load it.
              </Callout>
            ) : null}
            {renamed || describedDifferently ? (
              <Callout tone="info" title="Saving brings SKILL.md in line">
                {renamed ? (
                  <>
                    Its frontmatter names the skill <code className="font-mono text-xs">{stored?.name}</code>; saving
                    changes that to <code className="font-mono text-xs">{draft.slug}</code> so harnesses find it in its folder.{" "}
                  </>
                ) : null}
                {describedDifferently ? "Its frontmatter has a different description; saving replaces it with the one above." : null}
              </Callout>
            ) : null}
          </FormSection>

          <FormSection
            id="instructions"
            active={active}
            go={go}
            description="The body of SKILL.md: what the agent follows once it loads the skill. Name and description are added for you."
          >
            {sectionIssues("instructions")}
            <div className="flex flex-wrap items-center justify-between gap-2">
              <Segmented
                label="Instructions view"
                size="sm"
                value={bodyView}
                onChange={setBodyView}
                options={[
                  { value: "write", label: "Write" },
                  { value: "preview", label: "Preview" },
                ]}
              />
              <span className="text-xs text-muted-foreground">Markdown</span>
            </div>
            {bodyView === "write" ? (
              <Textarea
                id="skill-body"
                aria-label="Instructions"
                className="min-h-[320px] font-mono text-base md:text-xs leading-relaxed"
                spellCheck={false}
                value={draft.body}
                placeholder={BODY_PLACEHOLDER}
                onChange={(event) => set("body", event.target.value)}
              />
            ) : (
              <div className="min-h-[320px] rounded-lg border bg-card p-4">
                {draft.body.trim() ? <Markdown>{draft.body}</Markdown> : <p className="text-sm text-muted-foreground">Nothing written yet.</p>}
              </div>
            )}
            <Disclosure
              title="Other frontmatter"
              summary={extraLines ? `${extraLines} ${extraLines === 1 ? "line" : "lines"}` : "Optional keys such as license or allowed-tools"}
            >
              <Field
                label="YAML lines"
                htmlFor="skill-extra"
                hint="Added under name and description, as written."
              >
                <Textarea
                  id="skill-extra"
                  className="min-h-[80px] font-mono text-base md:text-xs"
                  spellCheck={false}
                  value={draft.extra}
                  onChange={(event) => set("extra", event.target.value)}
                  placeholder={"For example:\nlicense: MIT\nallowed-tools: Bash Read"}
                />
              </Field>
            </Disclosure>
          </FormSection>

          <FormSection
            id="files"
            active={active}
            go={go}
            description="Scripts, templates and references copied next to SKILL.md. Text files only."
          >
            {sectionIssues("files")}
            <div className="flex flex-wrap gap-2">
              <Button type="button" variant="outline" size="sm" onClick={() => addFile()}>
                <FilePlus2 /> New file
              </Button>
              <Button type="button" variant="outline" size="sm" onClick={() => uploadRef.current?.click()}>
                <Upload /> Upload files
              </Button>
              <input
                ref={uploadRef}
                type="file"
                multiple
                className="hidden"
                aria-label="Upload bundled files"
                onChange={(event) => void upload(event.target.files)}
              />
            </div>
            {draft.files.length ? (
              <div className="grid gap-4 md:grid-cols-[13rem_minmax(0,1fr)]">
                <ul className="max-h-80 space-y-0.5 overflow-y-auto rounded-lg border bg-card p-1" aria-label="Bundled files">
                  {draft.files.map((file, index) => {
                    const error = fileError(file);
                    return (
                      <li key={index}>
                        <button
                          type="button"
                          onClick={() => setSelectedFile(index)}
                          aria-current={index === selectedFile ? "true" : undefined}
                          className={cn(
                            "flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left transition-colors",
                            index === selectedFile ? "bg-accent text-accent-foreground" : "hover:bg-muted/60",
                          )}
                        >
                          <FileText className={cn("h-3.5 w-3.5 shrink-0", error ? "text-destructive" : "text-muted-foreground")} />
                          <span className={cn("min-w-0 flex-1 truncate font-mono text-xs", error && "text-destructive")}>
                            {file.path || "untitled"}
                          </span>
                          <span className="tabular shrink-0 text-xs text-muted-foreground">{sizeLabel(file.content)}</span>
                        </button>
                      </li>
                    );
                  })}
                </ul>
                {current ? (
                  <div className="min-w-0 space-y-3">
                    <div className="flex items-end gap-2">
                      <Field label="Path" htmlFor="skill-file-path" error={currentError} className="min-w-0 flex-1">
                        <Input
                          id="skill-file-path"
                          className="font-mono"
                          value={current.path}
                          onChange={(event) => setFile(selectedFile, { path: event.target.value })}
                          placeholder="For example: scripts/run.sh"
                          spellCheck={false}
                          autoComplete="off"
                        />
                      </Field>
                      <Button
                        type="button"
                        variant="ghost"
                        size="icon"
                        aria-label={`Remove ${current.path || "this file"}`}
                        className={cn(currentError && "mb-7")}
                        onClick={() => removeFile(selectedFile)}
                      >
                        <Trash2 />
                      </Button>
                    </div>
                    <Textarea
                      aria-label={`Contents of ${current.path || "this file"}`}
                      className="min-h-[240px] font-mono text-base md:text-xs"
                      spellCheck={false}
                      value={current.content}
                      onChange={(event) => setFile(selectedFile, { content: event.target.value })}
                    />
                  </div>
                ) : null}
              </div>
            ) : (
              <p className="text-[13px] text-muted-foreground">
                No files. Most skills need none; add scripts under <code className="font-mono text-xs">scripts/</code> (
                {SCRIPT_EXTENSIONS.join(", ")}) and they are made executable.
              </p>
            )}
          </FormSection>

          <FormSection
            id="tools"
            active={active}
            go={go}
            description="Command-line tools the instructions or scripts run. Only a worker that has every one of them takes a run that uses this skill."
          >
            {sectionIssues("tools")}
            <RequiredToolsPicker
              idPrefix="skill-tool"
              value={draft.requiredTools}
              onChange={(next) => set("requiredTools", next)}
            />
            <p className="text-[13px] text-muted-foreground">
              Add a tool to a worker under Workers → the setup → Extra command-line tools, or build it into the
              worker image. Exported SKILL.md files list these under{" "}
              <code className="font-mono text-xs">metadata.orbit-requires-tools</code>.
            </p>
          </FormSection>

          {/* Kept mounted while hidden so its pending edits are still saved with the skill. */}
          {access.available && !proposalOnly ? (
            <FormSection
              id="access-control"
              active={active}
              go={go}
              keepMounted
              description="Who can see this skill and attach it to agents. Saved together with the skill."
            >
              {sectionIssues("access-control")}
              <ResourceAccessFields
                ref={accessRef}
                resource="skills"
                resourceId={skill?.id}
                onDirtyChange={setAccessDirty}
              />
            </FormSection>
          ) : null}
        </div>
      </div>

      {/* Phones and tablets: Save stays within thumb reach. */}
      <div className="fixed inset-x-0 bottom-14 z-30 border-t bg-background/95 p-3 backdrop-blur lg:hidden">
        <div className="flex items-center justify-between gap-3">
          <Button asChild variant="ghost">
            <Link href={cancelHref}>Cancel</Link>
          </Button>
          <div className="flex items-center gap-2">
            {proposeButton()}
            <Button onClick={() => void submit()} loading={submitting} size="lg">
              {submitLabel}
            </Button>
          </div>
        </div>
      </div>
    </div>
    </SectionOrderContext.Provider>
  );
}
