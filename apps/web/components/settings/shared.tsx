import Link from "next/link";
import { BookOpen } from "lucide-react";

import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { docRoute } from "@/lib/docs";

/** Placeholder rows while a list loads. */
export function ListSkeleton({ rows = 3 }: { rows?: number }) {
  return (
    <Card className="overflow-hidden" aria-busy="true">
      {Array.from({ length: rows }).map((_, index) => (
        <div key={index} className="border-b px-5 py-3.5 last:border-b-0">
          <Skeleton className="h-9" />
        </div>
      ))}
    </Card>
  );
}

/**
 * A "Learn more" link to the handbook page for a section. `doc` is the docs slug
 * (`guide/settings`), optionally with a heading anchor (`guide/settings#audit-log`).
 */
export function LearnMore({ doc, children = "Learn more" }: { doc: string; children?: string }) {
  const [slug, hash] = doc.split("#");
  return (
    <Link
      href={`${docRoute(slug)}${hash ? `#${hash}` : ""}`}
      className="inline-flex items-center gap-1 whitespace-nowrap font-medium text-primary underline-offset-4 hover:underline"
    >
      <BookOpen className="h-3.5 w-3.5" aria-hidden />
      {children}
    </Link>
  );
}
