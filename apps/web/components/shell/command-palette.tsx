"use client";

import * as React from "react";
import { useRouter } from "next/navigation";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { useQuery } from "@tanstack/react-query";
import {
  BookOpen,
  Bot,
  Boxes,
  Cable,
  CornerDownLeft,
  Megaphone,
  Monitor,
  Moon,
  Play,
  Plus,
  Search,
  Sun,
  Workflow,
  type LucideIcon,
} from "lucide-react";

import { DialogOverlay, DialogPortal, useRestoreFocus } from "@/components/ui/dialog";
import { Kbd } from "@/components/ui/kbd";
import { executionTitle } from "@/components/executions/execution-row";
import { AgentStatusBadge, ExecutionStatusBadge } from "@/components/ui/status-badge";
import { PAGE_ICONS } from "@/components/shell/nav";
import { hasPermission } from "@/lib/access";
import { api } from "@/lib/api";
import { listOutputs } from "@/lib/outputs";
import { partialAgents } from "@/lib/agent-list";
import { fetchConnections, fetchProviders, fetchSkills, useAllAgents, useMe, unwrap } from "@/lib/queries";
import { queryKeys } from "@/lib/query-keys";
import { listAgentTeams } from "@/lib/teams";
import { START_WORK_PERMISSION, commandCursor, searchPagesFor, shellReads } from "@/lib/navigation";
import { confirmNavigation } from "@/lib/navigation-guard";
import { useTheme } from "@/lib/theme";
import { cn, plural } from "@/lib/utils";

interface Command {
  id: string;
  group: string;
  label: string;
  hint?: string;
  keywords?: string;
  icon: LucideIcon;
  trailing?: React.ReactNode;
  /** Listed only when the user has typed a search, not in the opening list. */
  searchOnly?: boolean;
  run: () => void;
}

const RUN_ID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;

const PaletteContext = React.createContext<{ open: () => void } | null>(null);

/** The palette, or null outside the signed-in shell (a page that may render either way). */
export function useOptionalCommandPalette() {
  return React.useContext(PaletteContext);
}

export function useCommandPalette() {
  const context = React.useContext(PaletteContext);
  if (!context) throw new Error("useCommandPalette must be used inside <CommandPaletteProvider>");
  return context;
}

function matches(command: Command, terms: string[]) {
  const haystack = `${command.label} ${command.keywords ?? ""} ${command.group}`.toLowerCase();
  return terms.every((term) => haystack.includes(term));
}

/**
 * ⌘K / Ctrl+K: jump to any page or agent, or start the common actions, without
 * walking the sidebar. One input, arrow keys, Enter.
 */
export function CommandPaletteProvider({ children }: { children: React.ReactNode }) {
  const router = useRouter();
  const [open, setOpen] = React.useState(false);
  const [query, setQuery] = React.useState("");
  const [cursor, setCursor] = React.useState(0);
  const listRef = React.useRef<HTMLDivElement>(null);
  const { setMode } = useTheme();
  const focus = useRestoreFocus();
  // Commands and pages this role can use; the rest are not offered.
  const me = useMe().data;
  const permissions = me?.permissions;
  const role = me?.user.role;
  // Disabling a query still exposes a cached result. Check access when listing commands too.
  const reads = React.useMemo(() => shellReads(permissions), [permissions]);
  const agents = useAllAgents({ status: "current", enabled: open && reads.agents });
  const lookup = (allowed: boolean) => ({ enabled: open && allowed, retry: false, staleTime: 30_000 } as const);
  const skills = useQuery({
    ...lookup(reads.agents),
    queryKey: queryKeys.skills,
    queryFn: fetchSkills,
  });
  const connections = useQuery({
    ...lookup(reads.connections),
    queryKey: queryKeys.connections,
    queryFn: fetchConnections,
  });
  const providers = useQuery({
    ...lookup(reads.providers),
    queryKey: queryKeys.providers,
    queryFn: fetchProviders,
  });
  const agentTeams = useQuery({ ...lookup(reads.harnesses), queryKey: queryKeys.agentTeams, queryFn: listAgentTeams });
  const outputs = useQuery({ ...lookup(reads.settings), queryKey: ["outputs"], queryFn: listOutputs });
  // A run's ID, pasted from a log or a colleague: looked up, so only one that exists is offered.
  const runId = RUN_ID.test(query.trim()) ? query.trim().toLowerCase() : "";
  const foundRun = useQuery({
    ...lookup(reads.executions && Boolean(runId)),
    queryKey: queryKeys.execution(runId),
    queryFn: async () =>
      unwrap(await api.GET("/api/v1/executions/{execution_id}", { params: { path: { execution_id: runId } } })),
  });

  React.useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setOpen((value) => {
          if (value) return false;
          // Never stack on top of another dialog (a confirmation, a form).
          return !document.querySelector('[role="dialog"], [role="alertdialog"]');
        });
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  React.useEffect(() => {
    if (open) {
      setQuery("");
      setCursor(0);
    }
  }, [open]);

  const visibleAgents = reads.agents ? agents.data : undefined;
  const commands = React.useMemo<Command[]>(() => {
    // Through the unsaved-changes guard, so a dirty form asks before it is left.
    const go = (href: string) => () => {
      void confirmNavigation(href).then((ok) => {
        if (ok) router.push(href);
      });
    };
    const actions: Command[] = [
      ...(hasPermission(permissions, START_WORK_PERMISSION)
        ? [{ id: "act-work", group: "Actions", label: "Start work", keywords: "run execute task new", icon: Play, run: go("/work") }]
        : []),
      ...(hasPermission(permissions, "agents:write")
        ? [{ id: "act-agent", group: "Actions", label: "New agent", keywords: "create add guided setup agent studio", icon: Plus, run: go("/agents/new") }]
        : []),
    ];
    const pages: Command[] = searchPagesFor(permissions, role).map(({ page, under }) => ({
      id: `nav-${page.href}`,
      group: "Go to",
      label: page.label,
      hint: under,
      keywords: `${under ?? ""} ${page.keywords ?? ""}`,
      icon: PAGE_ICONS[page.href],
      run: go(page.href),
    }));
    const agentCommands: Command[] = (visibleAgents?.items ?? []).map((agent) => ({
      id: `agent-${agent.id}`,
      group: "Agents",
      label: agent.name,
      keywords: `${agent.description ?? ""} ${agent.harness ?? ""}`,
      icon: Bot,
      trailing: <AgentStatusBadge status={agent.status} className="text-xs" />,
      run: go(`/agents/${agent.id}`),
    }));
    const theme: Command[] = [
      { id: "theme-light", group: "Theme", label: "Use light theme", keywords: "appearance", icon: Sun, run: () => setMode("light") },
      { id: "theme-dark", group: "Theme", label: "Use dark theme", keywords: "appearance night", icon: Moon, run: () => setMode("dark") },
      { id: "theme-system", group: "Theme", label: "Follow system theme", keywords: "appearance auto", icon: Monitor, run: () => setMode("system") },
    ];
    // Shown only once something is typed, so the opening list stays short.
    const resource = (
      group: string,
      icon: LucideIcon,
      items: Array<{ id: string; name: string; keywords?: string | null }> | undefined,
      href: (id: string) => string,
    ): Command[] =>
      (items ?? []).map((item) => ({
        id: `${group}-${item.id}`,
        group,
        label: item.name,
        keywords: item.keywords ?? undefined,
        icon,
        searchOnly: true,
        run: go(href(item.id)),
      }));
    const resources: Command[] = [
      ...resource(
        "Agent teams",
        Workflow,
        (reads.harnesses ? agentTeams.data : undefined)?.map((team) => ({ id: team.id, name: team.name, keywords: team.description })),
        (id) => `/agent-teams/${id}`,
      ),
      ...resource(
        "Skills",
        BookOpen,
        (reads.agents ? skills.data : undefined)?.map((skill) => ({ id: skill.id, name: skill.name, keywords: skill.slug })),
        (id) => `/skills/${id}`,
      ),
      ...resource(
        "Connections",
        Cable,
        (reads.connections ? connections.data : undefined)?.map((item) => ({ id: item.id, name: item.name, keywords: item.connectorName })),
        (id) => `/connections/${id}`,
      ),
      ...resource(
        "Model providers",
        Boxes,
        (reads.providers ? providers.data : undefined)?.map((item) => ({ id: item.id, name: item.name, keywords: item.kind })),
        (id) => `/models/${id}`,
      ),
      ...resource(
        "Notifications",
        Megaphone,
        (reads.settings ? outputs.data : undefined)?.map((item) => ({ id: item.id, name: item.name, keywords: item.kind })),
        (id) => `/outputs/${id}`,
      ),
    ];
    const found: Command[] =
      reads.executions && runId && foundRun.data
        ? [
            {
              id: `run-${runId}`,
              group: "Executions",
              label: executionTitle(foundRun.data),
              keywords: runId,
              icon: PAGE_ICONS["/executions"],
              trailing: (
                <ExecutionStatusBadge
                  status={foundRun.data.status}
                  waitingForApproval={foundRun.data.waitingForApproval}
                  className="text-xs"
                />
              ),
              run: go(`/executions/${runId}`),
            },
          ]
        : [];
    return [...found, ...actions, ...pages, ...agentCommands, ...resources, ...theme];
  }, [
    visibleAgents?.items,
    agentTeams.data,
    skills.data,
    connections.data,
    providers.data,
    outputs.data,
    runId,
    foundRun.data,
    permissions,
    reads,
    role,
    router,
    setMode,
  ]);

  const results = React.useMemo(() => {
    const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
    if (!terms.length) return commands.filter((command) => command.group !== "Theme" && !command.searchOnly);
    return commands.filter((command) => matches(command, terms));
  }, [commands, query]);

  React.useEffect(() => {
    setCursor(0);
  }, [query]);

  // Results also change when agents finish loading; keep the cursor on a real row.
  React.useEffect(() => {
    setCursor((value) => commandCursor(value, results.length));
  }, [results.length]);

  React.useEffect(() => {
    listRef.current
      ?.querySelector<HTMLElement>(`[data-index="${cursor}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [cursor]);

  function run(command: Command | undefined) {
    if (!command) return;
    setOpen(false);
    command.run();
  }

  function onKeyDown(event: React.KeyboardEvent) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setCursor((value) => commandCursor(value + 1, results.length));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setCursor((value) => commandCursor(value - 1, results.length));
    } else if (event.key === "Enter") {
      event.preventDefault();
      run(results[cursor]);
    }
  }

  const context = React.useMemo(() => ({ open: () => setOpen(true) }), []);
  let lastGroup = "";

  return (
    <PaletteContext.Provider value={context}>
      {children}
      <DialogPrimitive.Root open={open} onOpenChange={setOpen}>
        <DialogPortal>
          <DialogOverlay />
          <DialogPrimitive.Content
            onOpenAutoFocus={focus.remember}
            onCloseAutoFocus={focus.restore}
            aria-describedby={undefined}
            className="fixed left-1/2 top-[12vh] z-50 flex max-h-[min(34rem,76vh)] w-[calc(100%-1.5rem)] max-w-xl -translate-x-1/2 flex-col overflow-hidden rounded-xl border bg-popover shadow-overlay data-[state=open]:animate-overlay-in"
          >
            <DialogPrimitive.Title className="sr-only">Search and commands</DialogPrimitive.Title>
            <div className="flex items-center gap-2.5 border-b px-4">
              <Search className="h-4 w-4 shrink-0 text-muted-foreground" />
              {/* The dialog focuses this field itself, after it has noted what to return to. */}
              <input
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                onKeyDown={onKeyDown}
                placeholder="Search pages, agents, connections or a run ID"
                // 16px on phones: iOS zooms the page when a focused field is smaller.
                className="h-12 w-full bg-transparent text-base outline-none placeholder:text-muted-foreground md:text-[15px]"
                role="combobox"
                aria-label="Search pages, agents, skills, connections and more, or paste a run ID"
                aria-autocomplete="list"
                aria-expanded
                aria-controls="command-results"
                aria-activedescendant={results[cursor] ? `command-${results[cursor].id}` : undefined}
              />
              <Kbd className="hidden sm:inline-flex">Esc</Kbd>
            </div>
            <p className="sr-only" role="status">
              {results.length === 0 ? `Nothing matches ${query}` : plural(results.length, "result")}
            </p>
            <div
              ref={listRef}
              id="command-results"
              role="listbox"
              aria-label="Results"
              className="min-h-0 flex-1 overflow-y-auto p-1.5"
            >
              {results.length === 0 ? (
                <p role="presentation" className="px-3 py-8 text-center text-sm text-muted-foreground">
                  Nothing matches “{query}”.
                </p>
              ) : (
                results.map((command, index) => {
                  const heading = command.group !== lastGroup ? command.group : null;
                  lastGroup = command.group;
                  const active = index === cursor;
                  return (
                    <React.Fragment key={command.id}>
                      {heading ? (
                        // A visual divider only: a listbox may contain nothing but options.
                        <p
                          role="presentation"
                          className="px-2.5 pb-1 pt-2.5 text-xs font-medium text-muted-foreground first:pt-1"
                        >
                          {heading}
                        </p>
                      ) : null}
                      <button
                        type="button"
                        id={`command-${command.id}`}
                        role="option"
                        aria-selected={active}
                        // The input keeps focus and points at the active option; the
                        // options themselves are not tab stops.
                        tabIndex={-1}
                        data-index={index}
                        onMouseMove={() => setCursor(index)}
                        onClick={() => run(command)}
                        className={cn(
                          "flex w-full items-center gap-2.5 rounded-md px-2.5 py-2 text-left text-sm",
                          active ? "bg-accent text-accent-foreground" : "text-foreground",
                        )}
                      >
                        <command.icon className={cn("h-4 w-4 shrink-0", active ? "" : "text-muted-foreground")} />
                        <span className="min-w-0 flex-1 truncate">{command.label}</span>
                        {command.trailing}
                        {command.hint ? (
                          <span className="shrink-0 text-xs text-muted-foreground">{command.hint}</span>
                        ) : null}
                        {active ? <CornerDownLeft className="h-3.5 w-3.5 shrink-0 opacity-60" /> : null}
                      </button>
                    </React.Fragment>
                  );
                })
              )}
              {query.trim() && partialAgents(visibleAgents) ? (
                <p role="presentation" className="px-2.5 py-2 text-xs text-muted-foreground">
                  {partialAgents(visibleAgents)} The Agents page searches all of them.
                </p>
              ) : null}
            </div>
          </DialogPrimitive.Content>
        </DialogPortal>
      </DialogPrimitive.Root>
    </PaletteContext.Provider>
  );
}
