"use client";

import Link from "next/link";
import type { ReactNode } from "react";
import { usePathname } from "next/navigation";

import { cn } from "@/lib/utils";
import { useScrollAffordance } from "./use-scroll-affordance";

export interface LinkTab {
  href: string;
  label: string;
  /** Extra paths that also mark this tab current (a detail page under it). */
  match?: (pathname: string) => boolean;
  /** A count after the label. */
  trailing?: ReactNode;
}

/**
 * Tabs that are pages: each tab is a route, so it can be linked, opened in a new tab and
 * kept across reloads. The active one carries `aria-current`. `underline` looks like
 * `TabsList` and sits under a page title, for the sections of that page. `pills` sits above
 * the title, for the pages of a menu entry; the shell draws those (`AreaTabs`).
 */
export function LinkTabs({
  tabs,
  label,
  variant = "underline",
}: {
  tabs: LinkTab[];
  label: string;
  variant?: "underline" | "pills";
}) {
  const pills = variant === "pills";
  const pathname = usePathname() ?? "";
  // The strip keeps the current tab in view itself (it watches `aria-current`).
  const strip = useScrollAffordance<HTMLElement>();
  const isActive = (tab: LinkTab) => (tab.match ? tab.match(pathname) : pathname === tab.href);
  const activeHref = tabs.find(isActive)?.href;

  return (
    <nav
      aria-label={label}
      ref={strip.ref}
      style={strip.style}
      className={cn(
        "no-scrollbar relative flex w-full items-center overflow-x-auto text-muted-foreground",
        pills ? "gap-1" : "gap-5 border-b",
      )}
    >
      {tabs.map((tab) => {
        const active = tab.href === activeHref;
        return (
          <Link
            key={tab.href}
            href={tab.href}
            aria-current={active ? "page" : undefined}
            className={cn(
              pills
                ? "inline-flex h-11 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-md px-3 text-sm font-medium transition-colors focus-visible:outline-offset-[-2px] sm:h-9"
                : "-mb-px inline-flex min-h-11 items-center whitespace-nowrap border-b-2 border-transparent px-0.5 text-sm font-medium transition-colors hover:text-foreground focus-visible:outline-offset-[-2px] sm:min-h-0 sm:pb-2.5 sm:pt-1",
              pills && (active ? "bg-accent text-accent-foreground" : "hover:bg-muted/60 hover:text-foreground"),
              !pills && active && "border-primary text-foreground",
            )}
          >
            {tab.label}
            {tab.trailing}
          </Link>
        );
      })}
    </nav>
  );
}
