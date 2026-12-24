import type { ReactNode } from "react";
import Link from "next/link";
import { cn } from "@/lib/utils";

export interface Stat {
  label: string;
  value: ReactNode;
  detail?: ReactNode;
  href?: string;
  tone?: "default" | "danger" | "info" | "warning";
  glyph?: ReactNode;
}

const VALUE_TONE = {
  default: "text-foreground",
  danger: "text-destructive",
  info: "text-info",
  warning: "text-warning",
};

/**
 * Headline figures as one instrument panel: a single surface divided into cells
 * rather than separate cards, so the numbers read as one status line. The whole cell is
 * the link's target; the link itself is the label, so the list stays a list.
 */
export function StatStrip({ stats, className }: { stats: Stat[]; className?: string }) {
  return (
    <dl
      className={cn(
        "grid grid-cols-2 gap-px overflow-hidden rounded-xl border bg-border sm:grid-cols-3 xl:grid-cols-6",
        className,
      )}
    >
      {stats.map((stat) => (
        <div
          key={stat.label}
          className={cn(
            "relative bg-card p-4 transition-colors",
            stat.href && "hover:bg-muted focus-within:outline focus-within:outline-2 focus-within:-outline-offset-2 focus-within:outline-ring",
          )}
        >
          <dt className="text-[13px] text-muted-foreground">
            {stat.href ? (
              <Link href={stat.href} className="after:absolute after:inset-0 focus-visible:outline-none">
                {stat.label}
              </Link>
            ) : (
              stat.label
            )}
          </dt>
          <dd className="mt-1.5">
            <span
              className={cn(
                "font-display tabular flex items-center gap-2 text-[1.75rem] leading-none",
                VALUE_TONE[stat.tone ?? "default"],
              )}
            >
              {stat.value}
              {stat.glyph}
            </span>
            {stat.detail ? (
              <span className="mt-1.5 block text-[13px] text-muted-foreground">{stat.detail}</span>
            ) : null}
          </dd>
        </div>
      ))}
    </dl>
  );
}
