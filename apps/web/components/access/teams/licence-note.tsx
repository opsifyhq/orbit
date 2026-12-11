import Link from "next/link";
import { Lock } from "lucide-react";

import { ACCESS_DOCS } from "@/lib/access";
import { cn } from "@/lib/utils";

/**
 * Why a control is disabled: a licensed feature is missing. Sits next to the control it
 * explains, so nobody fills in a form the API will refuse.
 */
export function LicenceNote({ children, className }: { children: React.ReactNode; className?: string }) {
  return (
    <p className={cn("flex gap-2 text-[13px] text-muted-foreground", className)}>
      <Lock aria-hidden className="mt-0.5 h-3.5 w-3.5 shrink-0" />
      <span>
        {children}{" "}
        <Link href={ACCESS_DOCS.licensing} className="font-medium text-foreground underline underline-offset-2">
          About licenses
        </Link>
      </span>
    </p>
  );
}
