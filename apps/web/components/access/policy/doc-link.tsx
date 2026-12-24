import Link from "next/link";
import { BookOpen } from "lucide-react";

import { docRoute } from "@/lib/docs";

/** A "Learn more" link to a handbook page (`guide/rbac`, optionally `#anchor`). */
export function DocLink({ doc, children = "Learn more" }: { doc: string; children?: string }) {
  const [slug, hash] = doc.split("#");
  return (
    <Link
      href={`${docRoute(slug)}${hash ? `#${hash}` : ""}`}
      className="whitespace-nowrap font-medium text-primary underline-offset-4 hover:underline"
    >
      <BookOpen className="mr-1 inline h-3.5 w-3.5 align-[-0.15em]" aria-hidden />
      {children}
    </Link>
  );
}
