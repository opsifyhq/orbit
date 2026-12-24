"use client";

import { BookOpen } from "lucide-react";

import { DocNav } from "@/components/docs/doc-nav";
import { DocReader } from "@/components/docs/doc-reader";
import { useResourceTitle } from "@/components/shell/use-resource-title";
import { EmptyState } from "@/components/ui/empty-state";
import { LoadError } from "@/components/ui/load-error";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { useDocPage, useDocsIndex } from "@/lib/docs";
import { errorStatus } from "@/lib/http";

/** Documentation page: index on the left (a disclosure on phones), reader on the right. */
export function DocView({ slug }: { slug: string }) {
  const index = useDocsIndex();
  const page = useDocPage(slug);
  useResourceTitle(page.data?.title, "Documentation");

  return (
    <div className="space-y-6">
      <PageHeader
        title="Documentation"
        description="The ORBIT handbook, served by this installation. It works offline."
      />
      <div className="grid grid-cols-1 gap-4 lg:grid-cols-[15rem_minmax(0,1fr)] lg:gap-8">
        <aside>
          <DocNav
            index={index.data}
            loading={index.isLoading}
            current={slug}
            currentTitle={page.data?.title}
          />
        </aside>
        <article className="min-w-0 max-w-4xl">
          {index.isLoadingError ? (
            <div className="mb-6">
              <LoadError title="The list of pages could not be loaded" query={index} />
            </div>
          ) : null}
          {page.isLoading ? (
            <div className="space-y-3">
              <Skeleton className="h-8 w-2/3" />
              <Skeleton className="h-4 w-full" />
              <Skeleton className="h-4 w-5/6" />
              <Skeleton className="h-40 w-full" />
            </div>
          ) : page.data ? (
            <DocReader slug={slug} markdown={page.data.markdown} />
          ) : errorStatus(page.error) === 404 ? (
            <EmptyState
              icon={<BookOpen />}
              title="Page not found"
              description={`There is no documentation page "${slug}". Pick one from the index.`}
            />
          ) : (
            <LoadError title="This page could not be loaded" query={page} />
          )}
        </article>
      </div>
    </div>
  );
}
