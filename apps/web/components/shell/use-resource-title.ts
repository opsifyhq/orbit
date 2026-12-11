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
    document.title = resourcePageTitle(name, sectionLabel);
    return () => {
      document.title = previous;
    };
  }, [name, sectionLabel]);
}
