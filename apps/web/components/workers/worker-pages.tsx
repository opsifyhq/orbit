"use client";

import { LinkTabs } from "@/components/ui/link-tabs";
import { workerPagesFor } from "@/lib/navigation";
import { useMe } from "@/lib/queries";

/** Workers, Harnesses and Worker variables: one subject, three pages. Under the page title. */
export function WorkerPages() {
  const pages = workerPagesFor(useMe().data?.permissions);
  if (pages.length < 2) return null;
  return <LinkTabs label="Worker pages" tabs={pages.map(({ href, label }) => ({ href, label }))} />;
}
