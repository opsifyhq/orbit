"use client";

import { LinkTabs } from "@/components/ui/link-tabs";
import { WORKER_PAGES } from "@/lib/navigation";

/** Workers, Harnesses and Worker variables: one subject, three pages. Under the page title. */
export function WorkerPages() {
  return <LinkTabs label="Worker pages" tabs={WORKER_PAGES.map(({ href, label }) => ({ href, label }))} />;
}
