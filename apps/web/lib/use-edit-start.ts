"use client";

import { useRef, type RefObject } from "react";

/**
 * The item's `updatedAt` when this edit started. The item keeps refreshing in the
 * background, so the latest one is not it; the API refuses a save based on an older one.
 *
 * Set `current` to null once this page's own save is refreshed: saving access also moves
 * `updatedAt`, and a second save must not be refused because of the first.
 */
export function useEditStart(updatedAt: string | undefined): RefObject<string | null> {
  const start = useRef<string | null>(null);
  if (updatedAt && start.current === null) start.current = updatedAt;
  return start;
}
