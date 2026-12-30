"use client";

import { WaitingCount } from "@/components/shell/nav-signal";
import { LinkTabs } from "@/components/ui/link-tabs";
import { tabsFor, waitingOn, type NavSignals } from "@/lib/navigation";
import { useMe } from "@/lib/queries";

/**
 * The pages of the current menu entry, above the page title. The shell draws them, so every
 * entry shows its pages the same way. A full-page editor on a tab's own address hides them
 * with `data-full-editor`: it has its own way back.
 */
export function AreaTabs({ pathname, signals }: { pathname: string; signals: NavSignals }) {
  const me = useMe().data;
  const permissions = me?.permissions;
  const role = me?.user.role;
  const area = tabsFor(pathname, permissions, role);
  if (!area) return null;
  return (
    <div className="mb-5 group-has-[[data-full-editor]]/main:hidden lg:-mt-5 lg:mb-6">
      <LinkTabs
        variant="pills"
        label={`${area.entry.label} pages`}
        tabs={area.entry.pages.map((page) => ({
          href: page.href,
          label: page.tab ?? page.label,
          match: () => page.href === area.page.href,
          trailing: <WaitingCount count={waitingOn([page.href], signals)} />,
        }))}
      />
    </div>
  );
}
