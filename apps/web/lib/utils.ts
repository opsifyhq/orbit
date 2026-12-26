import { clsx, type ClassValue } from "clsx";
import { twMerge } from "tailwind-merge";

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

export function titleCase(value: string): string {
  return value
    .replace(/[_-]+/g, " ")
    .replace(/\b\w/g, (char) => char.toUpperCase())
    .trim();
}

export function truncate(value: string, length = 120): string {
  if (value.length <= length) return value;
  return `${value.slice(0, length - 1).trimEnd()}…`;
}

export function formatDateTime(value?: string | null): string {
  if (!value) return "—";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "—";
  return date.toLocaleString(undefined, {
    year: date.getFullYear() === new Date().getFullYear() ? undefined : "numeric",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    // 24-hour, matching the timeline and logs, so one page never mixes clocks.
    hourCycle: "h23",
    // Two people who compare a time may be in two zones.
    timeZoneName: "short",
  });
}

export function formatDate(value?: string | null): string {
  if (!value) return "—";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "—";
  return date.toLocaleDateString(undefined, {
    year: "numeric",
    month: "short",
    day: "numeric",
  });
}

export function relativeTime(value?: string | null): string {
  if (!value) return "—";
  const date = new Date(value);
  const diff = Date.now() - date.getTime();
  if (Number.isNaN(diff)) return "—";
  const abs = Math.abs(diff);
  const units: Array<[Intl.RelativeTimeFormatUnit, number]> = [
    ["year", 365 * 24 * 3600_000],
    ["month", 30 * 24 * 3600_000],
    ["day", 24 * 3600_000],
    ["hour", 3600_000],
    ["minute", 60_000],
    ["second", 1000],
  ];
  const formatter = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
  for (const [unit, ms] of units) {
    if (abs >= ms || unit === "second") {
      return formatter.format(Math.round(-diff / ms), unit);
    }
  }
  return "just now";
}

/** A configured timeout as whole minutes where possible, otherwise minutes and seconds. */
export function formatTimeout(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "—";
  if (seconds % 60 === 0) return `${seconds / 60} min`;
  if (seconds < 60) return `${seconds} s`;
  return `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
}

/** Whole or two-decimal minutes for the Agent Studio number input. */
export function timeoutMinutes(seconds: number): number {
  return Math.round((seconds / 60) * 100) / 100;
}

/** The API's run timeout range, in seconds, and the Agent Studio default (5 minutes). */
export const TIMEOUT_SECONDS = { min: 1, max: 86_400, default: 300 } as const;

/**
 * Seconds for the minutes typed into the timeout box, or null while the text is not a
 * time the API accepts (empty, zero, over 24 hours, not a number). The box keeps what was
 * typed, so emptying it to retype no longer saves a one-second timeout.
 */
export function timeoutSecondsFromMinutes(text: string): number | null {
  const trimmed = text.trim();
  const minutes = Number(trimmed);
  if (!trimmed || !Number.isFinite(minutes)) return null;
  const seconds = Math.round(minutes * 60);
  return seconds >= TIMEOUT_SECONDS.min && seconds <= TIMEOUT_SECONDS.max ? seconds : null;
}

/**
 * The timeout once the box loses focus: empty means the default, a number out of range is
 * clamped, and text that is not a number keeps the current value.
 */
export function settleTimeoutMinutes(text: string, current: number): number {
  if (!text.trim()) return TIMEOUT_SECONDS.default;
  const minutes = Number(text.trim());
  if (!Number.isFinite(minutes)) return current;
  return Math.min(TIMEOUT_SECONDS.max, Math.max(TIMEOUT_SECONDS.min, Math.round(minutes * 60)));
}

export function formatDuration(start?: string | null, end?: string | null): string {
  if (!start) return "—";
  const startMs = new Date(start).getTime();
  const endMs = end ? new Date(end).getTime() : Date.now();
  if (Number.isNaN(startMs) || Number.isNaN(endMs)) return "—";
  return formatElapsed(endMs - startMs);
}

/** A span of milliseconds as the two most significant units: `850ms`, `4.2s`, `2m 5s`, `3h 12m`. */
export function formatElapsed(elapsedMs: number): string {
  const ms = Math.max(0, Math.round(elapsedMs));
  if (ms < 1000) return `${ms}ms`;
  // Round once, then split: rounding the remainder alone produced "1m 60s".
  if (ms < 59_950) return `${(ms / 1000).toFixed(1)}s`;
  const totalSeconds = Math.round(ms / 1000);
  if (totalSeconds < 3600) {
    return `${Math.floor(totalSeconds / 60)}m ${totalSeconds % 60}s`;
  }
  const totalMinutes = Math.round(totalSeconds / 60);
  if (totalMinutes < 24 * 60) {
    return `${Math.floor(totalMinutes / 60)}h ${totalMinutes % 60}m`;
  }
  const totalHours = Math.round(totalMinutes / 60);
  return `${Math.floor(totalHours / 24)}d ${totalHours % 24}h`;
}

export function formatTokens(value?: number | null): string {
  if (value === null || value === undefined) return "—";
  if (value < 1000) return String(value);
  // 999,960 must read "1.0M", not "1000.0k".
  if (value < 999_950) return `${(value / 1000).toFixed(1)}k`;
  return `${(value / 1_000_000).toFixed(1)}M`;
}

export function isTerminalStatus(status?: string | null): boolean {
  return ["succeeded", "failed", "timed_out", "cancelled", "rejected"].includes(
    status ?? "",
  );
}

/** An address without the slashes at its end. */
export const trimUrl = (value: string) => value.trim().replace(/\/+$/, "");

export { plural } from "./plural.ts";
