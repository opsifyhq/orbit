"use client";

import Link from "next/link";
import { usePathname } from "next/navigation";

import { cn } from "@/lib/utils";
import { useScrollAffordance } from "./use-scroll-affordance";

export interface LinkTab {
  href: string;
  label: string;
  /** Extra paths that also mark this tab current (a detail page under it). */
  match?: (pathname: string) => boolean;
}

/**
 * Tabs that are pages: each tab is a route, so it can be linked, opened in a new tab and
 * kept across reloads. Same look as `TabsList`; the active one carries `aria-current`.
 */
export function LinkTabs({ tabs, label }: { tabs: LinkTab[]; label: string }) {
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
      className="no-scrollbar relative flex w-full items-center gap-5 overflow-x-auto border-b text-muted-foreground"
    >
      {tabs.map((tab) => {
        const active = tab.href === activeHref;
        return (
          <Link
            key={tab.href}
            href={tab.href}
            aria-current={active ? "page" : undefined}
            className={cn(
              "-mb-px inline-flex min-h-11 items-center whitespace-nowrap border-b-2 border-transparent px-0.5 text-sm font-medium transition-colors hover:text-foreground focus-visible:outline-offset-[-2px] sm:min-h-0 sm:pb-2.5 sm:pt-1",
              active && "border-primary text-foreground",
            )}
          >
            {tab.label}
          </Link>
        );
      })}
    </nav>
  );
}
