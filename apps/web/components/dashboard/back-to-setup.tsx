"use client";

import Link from "next/link";
import { usePathname } from "next/navigation";
import { useEffect, useState } from "react";
import { ChevronLeft } from "lucide-react";

const KEY = "orbit.setup.following";

/** A step of the setup checklist was opened: the pages it leads to link back to the steps. */
export function followSetup() {
  try {
    sessionStorage.setItem(KEY, "1");
  } catch {
    // Without storage the link back is missing; the menu still leads to Overview.
  }
}

/** "Back to the setup steps", on every page someone reaches from a step until they return. */
export function BackToSetup() {
  const pathname = usePathname();
  const [following, setFollowing] = useState(false);
  useEffect(() => {
    try {
      if (pathname === "/") sessionStorage.removeItem(KEY);
      setFollowing(pathname !== "/" && sessionStorage.getItem(KEY) === "1");
    } catch {
      setFollowing(false);
    }
  }, [pathname]);
  if (!following) return null;
  return (
    <p className="mb-4">
      <Link
        href="/"
        className="-ml-1 inline-flex min-h-8 items-center gap-0.5 rounded-md pr-2 text-[13px] font-medium text-primary underline-offset-4 hover:underline"
      >
        <ChevronLeft className="h-4 w-4" /> Back to the setup steps
      </Link>
    </p>
  );
}
