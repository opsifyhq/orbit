"use client";

import { useLicense } from "@/lib/queries";
import { cn } from "@/lib/utils";

/**
 * Whether the license lets a resource be limited to a team or kept private. Without it
 * there is nothing to choose, so an editor leaves its Access control step out and shows
 * `OrganizationVisibilityNote` instead. While the license loads neither is shown. When it
 * could not be read the step stays: `ResourceAccessFields` says so there and offers a retry.
 */
export function useAccessControlAvailable(): { available: boolean; loading: boolean } {
  const license = useLicense();
  const features = license.data?.license.features ?? [];
  // Not `isError`: showing the step reads the license again, and that would hide the step.
  const unread = !license.data && license.errorUpdateCount > 0;
  return {
    available: unread || (features.includes("teams") && features.includes("resource_permissions")),
    loading: !license.data && !unread,
  };
}

/** The sections of an editor, without the access step when there is nothing to choose in it. */
export function withoutAccessStep<Id extends string>(order: readonly Id[], accessId: Id, available: boolean): Id[] {
  return available ? [...order] : order.filter((id) => id !== accessId);
}

/** Who can see the item when access control is not licensed: one line, no step. */
export function OrganizationVisibilityNote({ className }: { className?: string }) {
  return <p className={cn("text-[13px] text-muted-foreground", className)}>Visible to everyone in the organization.</p>;
}
