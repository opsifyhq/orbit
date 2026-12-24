"use client";

import { useEffect } from "react";

import { resourcePageTitle } from "@/lib/page-title";

/**
 * Name the browser tab after the object a detail page shows. The shell sets the section
 * title; this replaces it while the page is open and restores it on the way out.
 */
export function useResourceTitle(name: string | null | undefined, sectionLabel: string) {
  useEffect(() => {
    if (!name?.trim()) return;
    const previous = document.title;
    const own = resourcePageTitle(name, sectionLabel);
    document.title = own;
    return () => {
      // Another section has already set its own title by now: leave that one.
      if (document.title === own) document.title = previous;
    };
  }, [name, sectionLabel]);
}
