"use client";

import Link from "next/link";
import { useEffect, useRef } from "react";
import { Play, Search } from "lucide-react";

import { BrandLockup } from "@/components/shell/brand";
import { useCommandPalette } from "@/components/shell/command-palette";
import { ENTRY_ICONS } from "@/components/shell/nav";
import { NavSignal } from "@/components/shell/nav-signal";
import { UserMenu } from "@/components/shell/user-menu";
import { Kbd } from "@/components/ui/kbd";
import { hasPermission } from "@/lib/access";
import {
  START_WORK_PERMISSION,
  entryHref,
  isWorkPath,
  locate,
  navEntriesFor,
  type MenuEntry,
  type NavSignals,
} from "@/lib/navigation";
import { useMe } from "@/lib/queries";
import { cn } from "@/lib/utils";

export function NavLink({
  entry,
  active,
  signals,
  onNavigate,
  size = "default",
}: {
  entry: MenuEntry;
  active: boolean;
  signals: NavSignals;
  onNavigate?: () => void;
  size?: "default" | "lg";
}) {
  const Icon = ENTRY_ICONS[entry.id];
  return (
    <Link
      href={entryHref(entry, signals)}
      onClick={onNavigate}
      aria-current={active ? "page" : undefined}
      className={cn(
        "group relative flex items-center gap-2.5 rounded-md px-2.5 text-sm font-medium transition-colors",
        size === "lg" ? "h-11 text-[15px]" : "h-9",
        active
          ? "bg-ink-raised text-ink-foreground"
          : "text-ink-muted hover:bg-ink-raised/60 hover:text-ink-foreground",
      )}
    >
      {active ? (
        <span className="absolute inset-y-2 left-0 w-0.5 rounded-full bg-ink-accent" aria-hidden />
      ) : null}
      <Icon
        className={cn("h-4 w-4 shrink-0", active ? "text-ink-accent" : "text-ink-muted group-hover:text-ink-foreground")}
      />
      <span className="min-w-0 flex-1 truncate">{entry.label}</span>
      <NavSignal entry={entry} signals={signals} />
    </Link>
  );
}

/** The menu: the daily entries, then a line, then Settings and Documentation. */
export function NavList({
  entries,
  current,
  signals,
  size,
  onNavigate,
}: {
  entries: MenuEntry[];
  /** Id of the entry the open page is under. */
  current: string | undefined;
  signals: NavSignals;
  size?: "default" | "lg";
  onNavigate?: () => void;
}) {
  return (
    <ul className="space-y-0.5">
      {entries.map((entry, index) => (
        <li
          key={entry.id}
          className={cn(entry.secondary && !entries[index - 1]?.secondary && "mt-3 border-t border-ink-border pt-3")}
        >
          <NavLink
            entry={entry}
            active={entry.id === current}
            signals={signals}
            size={size}
            onNavigate={onNavigate}
          />
        </li>
      ))}
    </ul>
  );
}

export function Sidebar({ pathname, signals }: { pathname: string; signals: NavSignals }) {
  const palette = useCommandPalette();
  // Only what this role can use: no entry leads to a page that refuses it.
  const me = useMe().data;
  const permissions = me?.permissions;
  const role = me?.user.role;
  const entries = navEntriesFor(permissions, role);
  const current = locate(pathname)?.entry.id;
  const canStartWork = hasPermission(permissions, START_WORK_PERMISSION);
  // Keep the current page's entry in view when the window is short.
  const navRef = useRef<HTMLElement>(null);
  useEffect(() => {
    navRef.current?.querySelector('[aria-current="page"]')?.scrollIntoView({ block: "nearest" });
  }, [pathname]);

  return (
    <aside
      data-ink
      className="fixed inset-y-0 left-0 z-40 hidden w-[15.5rem] flex-col border-r border-ink-border bg-ink text-ink-foreground lg:flex"
    >
      <div className="flex h-14 shrink-0 items-center px-4">
        <Link href="/" className="rounded-md">
          <BrandLockup />
          <span className="sr-only">, to Overview</span>
        </Link>
      </div>

      <div className="space-y-2 px-3 pb-3">
        <button
          type="button"
          onClick={palette.open}
          className="flex h-9 w-full items-center gap-2 rounded-md border border-ink-border bg-ink-raised/60 px-2.5 text-[13px] text-ink-muted transition-colors hover:border-ink-muted/40 hover:text-ink-foreground"
        >
          <Search className="h-4 w-4" />
          <span className="flex-1 text-left">Search or jump to</span>
          <Kbd className="border-ink-muted/40 text-ink-muted">⌘K</Kbd>
        </button>
        {canStartWork ? (
          <Link
            href="/work"
            aria-current={isWorkPath(pathname) ? "page" : undefined}
            className="flex h-9 w-full items-center justify-center gap-2 rounded-md bg-primary text-sm font-semibold text-primary-foreground transition-colors hover:bg-primary/90"
          >
            <Play className="h-4 w-4" /> Start work
          </Link>
        ) : null}
      </div>

      <nav ref={navRef} aria-label="Main" className="nav-scroll min-h-0 flex-1 overflow-y-auto px-3 pb-4">
        <NavList entries={entries} current={current} signals={signals} />
      </nav>

      <div className="shrink-0 border-t border-ink-border p-2">
        <UserMenu />
      </div>
    </aside>
  );
}
