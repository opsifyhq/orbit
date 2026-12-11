"use client";

import * as React from "react";
import { cn } from "@/lib/utils";
import { useScrollAffordance } from "./use-scroll-affordance";

export interface SegmentOption<T extends string> {
  value: T;
  label: React.ReactNode;
  count?: number;
}

/**
 * One-of-many filter. A radio group in behaviour (arrow keys move the choice) so a
 * keyboard user lands on it once instead of tabbing through every option.
 *
 * On a phone the options wrap onto more lines, so none is hidden. Wider, a track that
 * still overflows scrolls, fades the edge that hides options and keeps the choice in view.
 */
export function Segmented<T extends string>({
  value,
  onChange,
  options,
  label,
  className,
  size = "default",
}: {
  value: T;
  onChange: (value: T) => void;
  options: ReadonlyArray<SegmentOption<T>>;
  label: string;
  className?: string;
  size?: "default" | "sm";
}) {
  const refs = React.useRef<Array<HTMLButtonElement | null>>([]);
  const track = useScrollAffordance<HTMLDivElement>();

  function onKeyDown(event: React.KeyboardEvent, index: number) {
    const delta =
      event.key === "ArrowRight" || event.key === "ArrowDown"
        ? 1
        : event.key === "ArrowLeft" || event.key === "ArrowUp"
          ? -1
          : 0;
    if (!delta) return;
    event.preventDefault();
    const next = (index + delta + options.length) % options.length;
    onChange(options[next].value);
    refs.current[next]?.focus();
  }

  return (
    <div
      ref={track.ref}
      style={track.style}
      role="radiogroup"
      aria-label={label}
      className={cn(
        "no-scrollbar relative inline-flex max-w-full items-center gap-0.5 overflow-x-auto rounded-lg border bg-muted/60 p-0.5",
        // A phone has no room to scroll a filter it cannot see: the options wrap instead.
        "max-sm:flex-wrap",
        className,
      )}
    >
      {options.map((option, index) => {
        const active = option.value === value;
        return (
          <button
            key={option.value}
            ref={(node) => {
              refs.current[index] = node;
            }}
            type="button"
            role="radio"
            aria-checked={active}
            tabIndex={active ? 0 : -1}
            onClick={() => onChange(option.value)}
            onKeyDown={(event) => onKeyDown(event, index)}
            className={cn(
              // The track scrolls, so it clips: draw the focus ring inside the segment.
              "inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-[7px] font-medium transition-colors focus-visible:-outline-offset-2",
              // Both sizes keep the 32px touch target; "sm" only tightens the padding.
              size === "sm" ? "h-8 px-2.5 text-[13px]" : "h-8 px-3 text-[13px]",
              active
                ? "bg-card text-foreground ring-1 ring-border-strong/70"
                : "text-muted-foreground hover:text-foreground",
            )}
          >
            {option.label}
            {option.count !== undefined ? (
              <span className={cn("tabular text-xs", active ? "text-muted-foreground" : "opacity-70")}>
                {option.count}
              </span>
            ) : null}
          </button>
        );
      })}
    </div>
  );
}
