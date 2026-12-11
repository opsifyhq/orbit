"use client";

import { useCallback, useEffect, useState } from "react";

/**
 * A tab kept in the URL hash (`#members`), so it can be linked and survives a reload.
 * Reads the hash on mount and on `hashchange`; switching tabs replaces the history entry
 * instead of adding one. `aliases` maps old hashes to current tabs.
 */
export function useHashTab<T extends string>(
  tabs: readonly T[],
  fallback: T,
  aliases: Readonly<Record<string, T>> = {},
): [T, (next: string) => void] {
  const [tab, setTab] = useState<T>(fallback);

  useEffect(() => {
    const read = () => {
      const hash = window.location.hash.slice(1);
      const resolved = (tabs as readonly string[]).includes(hash) ? (hash as T) : aliases[hash];
      if (resolved) setTab(resolved);
    };
    read();
    window.addEventListener("hashchange", read);
    return () => window.removeEventListener("hashchange", read);
    // The tab list and aliases are constants at every call site.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const select = useCallback(
    (next: string) => {
      if (!(tabs as readonly string[]).includes(next)) return;
      setTab(next as T);
      try {
        window.history.replaceState(null, "", `#${next}`);
      } catch {
        // The tab still switches; only the link is lost.
      }
    },
    [tabs],
  );

  return [tab, select];
}
