"use client";

import * as React from "react";
import Link from "next/link";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { Menu, Play, Search, X } from "lucide-react";

import { BrandLockup } from "@/components/shell/brand";
import { useCommandPalette } from "@/components/shell/command-palette";
import { ENTRY_ICONS } from "@/components/shell/nav";
import { NavList } from "@/components/shell/sidebar";
import { UserMenuCompact } from "@/components/shell/user-menu";
import { DialogOverlay, DialogPortal, useRestoreFocus } from "@/components/ui/dialog";
import { hasPermission } from "@/lib/access";
import {
  START_WORK_PERMISSION,
  entryHref,
  isWorkPath,
  locate,
  mobilePrimaryFor,
  navEntriesFor,
  waitingOn,
  type NavSignals,
} from "@/lib/navigation";
import { useMe } from "@/lib/queries";
import { cn } from "@/lib/utils";

/** Phone top bar: where you are, search, account. Nothing else competes for it. */
export function MobileHeader() {
  const palette = useCommandPalette();
  return (
    <header
      data-ink
      className="sticky top-0 z-30 flex h-14 items-center gap-2 border-b border-ink-border bg-ink px-3 text-ink-foreground lg:hidden"
    >
      <Link href="/" className="flex h-9 items-center rounded-md px-1">
        <BrandLockup />
        <span className="sr-only">, to Overview</span>
      </Link>
      <span className="flex-1" />
      <button
        type="button"
        onClick={palette.open}
        aria-label="Search"
        className="flex h-9 w-9 items-center justify-center rounded-md text-ink-muted transition-colors hover:bg-ink-raised hover:text-ink-foreground"
      >
        <Search className="h-[18px] w-[18px]" />
      </button>
      <UserMenuCompact />
    </header>
  );
}

/**
 * Phone bottom bar: the four daily destinations plus "More", which opens every
 * other entry. Nothing in the product is desktop-only.
 */
export function MobileTabBar({ pathname, signals }: { pathname: string; signals: NavSignals }) {
  const [open, setOpen] = React.useState(false);
  const focus = useRestoreFocus();
  // Only what this role can use, here and in the More sheet.
  const me = useMe().data;
  const permissions = me?.permissions;
  const role = me?.user.role;
  const entries = navEntriesFor(permissions, role);
  const current = isWorkPath(pathname) ? "work" : locate(pathname)?.entry.id;
  const canStartWork = hasPermission(permissions, START_WORK_PERMISSION);
  const primary = mobilePrimaryFor(permissions, role);
  // Start work is its own destination (the button in the More sheet), not one of "More"'s pages.
  // A page whose entry this role does not see (a change opened from its agent) marks nothing.
  const inMore = entries.some((entry) => entry.id === current) && !primary.includes(current ?? "");

  React.useEffect(() => {
    setOpen(false);
  }, [pathname]);

  const tabClass = (active: boolean) =>
    cn(
      "relative flex min-h-[56px] flex-col items-center justify-center gap-1 text-xs font-medium transition-colors",
      active ? "text-ink-foreground" : "text-ink-muted",
    );

  return (
    <>
      <nav
        data-ink
        aria-label="Primary"
        className="safe-bottom fixed inset-x-0 bottom-0 z-40 grid auto-cols-fr grid-flow-col border-t border-ink-border bg-ink lg:hidden"
      >
        {primary.map((id) => {
          const entry = entries.find((item) => item.id === id);
          const active = id === current;
          const Icon = ENTRY_ICONS[id];
          const waiting = entry ? waitingOn(entry.pages.map((page) => page.href), signals) : 0;
          const running = id === "executions" ? signals.runningExecutions : 0;
          const badge = waiting || running;
          return (
            <Link
              key={id}
              href={entry ? entryHref(entry, signals) : "/work"}
              aria-current={active ? "page" : undefined}
              className={tabClass(active)}
            >
              {active ? <span className="absolute inset-x-5 top-0 h-0.5 rounded-full bg-ink-accent" aria-hidden /> : null}
              <span className="relative">
                <Icon className={cn("h-5 w-5", active && "text-ink-accent")} />
                {badge > 0 ? (
                  <span
                    className={cn(
                      "tabular absolute -right-2.5 -top-1.5 flex h-[18px] min-w-[18px] items-center justify-center rounded-full px-1 text-xs font-bold leading-none text-ink",
                      waiting ? "bg-warning" : "bg-info",
                    )}
                  >
                    <span aria-hidden>{badge > 9 ? "9+" : badge}</span>
                    <span className="sr-only">{waiting ? `${waiting} waiting` : `${running} running`}</span>
                  </span>
                ) : null}
              </span>
              <span className="text-center [overflow-wrap:anywhere]">{entry?.label ?? "Start work"}</span>
            </Link>
          );
        })}
        <button
          type="button"
          onClick={() => setOpen(true)}
          aria-haspopup="dialog"
          aria-expanded={open}
          className={tabClass(inMore)}
        >
          {inMore ? <span className="absolute inset-x-5 top-0 h-0.5 rounded-full bg-ink-accent" aria-hidden /> : null}
          <Menu className={cn("h-5 w-5", inMore && "text-ink-accent")} />
          More
        </button>
      </nav>

      <DialogPrimitive.Root open={open} onOpenChange={setOpen}>
        <DialogPortal>
          <DialogOverlay className="lg:hidden" />
          <DialogPrimitive.Content
            onOpenAutoFocus={focus.remember}
            onCloseAutoFocus={focus.restore}
            data-ink
            aria-describedby={undefined}
            className="safe-bottom fixed inset-x-0 bottom-0 z-50 flex max-h-[88dvh] flex-col rounded-t-2xl border-t border-ink-border bg-ink text-ink-foreground data-[state=open]:animate-sheet-in lg:hidden"
          >
            <div className="flex items-center justify-between px-4 pb-1 pt-3">
              <DialogPrimitive.Title className="font-display text-base">Menu</DialogPrimitive.Title>
              <DialogPrimitive.Close
                aria-label="Close"
                className="flex h-9 w-9 items-center justify-center rounded-md text-ink-muted hover:bg-ink-raised hover:text-ink-foreground"
              >
                <X className="h-5 w-5" />
              </DialogPrimitive.Close>
            </div>
            <div className="min-h-0 flex-1 overflow-y-auto px-3 pb-4">
              {canStartWork ? (
                <Link
                  href="/work"
                  onClick={() => setOpen(false)}
                  className="mb-1 mt-2 flex h-11 items-center justify-center gap-2 rounded-md bg-primary text-[15px] font-semibold text-primary-foreground"
                >
                  <Play className="h-4 w-4" /> Start work
                </Link>
              ) : null}
              <nav aria-label="Menu" className="mt-4">
                <NavList
                  entries={entries}
                  current={current}
                  signals={signals}
                  size="lg"
                  onNavigate={() => setOpen(false)}
                />
              </nav>
            </div>
          </DialogPrimitive.Content>
        </DialogPortal>
      </DialogPrimitive.Root>
    </>
  );
}
