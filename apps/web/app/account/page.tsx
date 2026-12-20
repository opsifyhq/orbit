"use client";

import { LogOut } from "lucide-react";

import { AccountDetails } from "@/components/account/account-details";
import { ApiTokens } from "@/components/account/api-tokens";
import { Button } from "@/components/ui/button";
import { PageHeader } from "@/components/ui/page-header";
import { useMe } from "@/lib/queries";
import { signOut } from "@/lib/session";
import { hasPermission } from "@/lib/access";

/** Your own account: who you are, what your role allows, your API tokens, and sign out. */
export default function AccountPage() {
  const me = useMe();
  const permissions = me.data?.permissions ?? [];
  const canSeeTokens = hasPermission(permissions, "settings:read");
  const canManageTokens = hasPermission(permissions, "settings:write");

  return (
    <div className="max-w-3xl space-y-8">
      <PageHeader title="Your account" description="Who you are in ORBIT, what your role allows, and your API tokens." />

      <AccountDetails />

      {/* Listing tokens needs settings:read; without it the section would only show an error. */}
      {canSeeTokens ? <ApiTokens canManage={canManageTokens} /> : null}

      <section className="flex flex-col gap-3 border-t pt-6 sm:flex-row sm:items-center sm:justify-between">
        <div className="min-w-0">
          <h2 className="text-[15px] font-semibold">Sign out</h2>
          <p className="mt-0.5 text-[13px] text-muted-foreground">
            Ends your session in this browser. Your API tokens keep working.
          </p>
        </div>
        <Button variant="outline" className="self-start sm:self-auto" onClick={() => signOut()}>
          <LogOut /> Sign out
        </Button>
      </section>
    </div>
  );
}
