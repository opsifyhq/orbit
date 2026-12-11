"use client";

import { useEffect, useState } from "react";
import { useRouter } from "next/navigation";

import { AuditTab } from "@/components/settings/audit-tab";
import { InstallationTab } from "@/components/settings/installation-tab";
import { PoliciesTab } from "@/components/settings/policies-tab";
import { SignInTab } from "@/components/settings/sign-in-tab";
import { Callout } from "@/components/ui/callout";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { ACCESS_ROUTES } from "@/lib/access";
import { useMe } from "@/lib/queries";
import { useHashTab } from "@/lib/use-hash-tab";

const TABS = [
  // Reading the sign-in settings needs settings:write (GET /settings/oidc).
  { id: "sign-in", label: "Sign-in", permission: "settings:write" },
  { id: "policies", label: "Policies", permission: "settings:read" },
  { id: "installation", label: "License and installation", permission: "settings:read" },
  { id: "audit", label: "Audit log", permission: "audit:read" },
] as const;
type TabId = (typeof TABS)[number]["id"];
const TAB_IDS = TABS.map((tab) => tab.id);

/** Tab names from before the Access area and Your account existed. */
const TAB_ALIASES: Record<string, TabId> = { sso: "sign-in", platform: "installation" };

/** Old tabs that moved to another page. */
const MOVED: Record<string, string> = {
  account: "/account",
  tokens: "/account#tokens",
  members: ACCESS_ROUTES.people,
};

export default function SettingsPage() {
  const router = useRouter();
  const me = useMe();
  const permissions = me.data?.permissions ?? [];
  const [tab, selectTab] = useHashTab<TabId>(TAB_IDS, "sign-in", TAB_ALIASES);
  // Kept here, not in the form, so "restart the API" survives switching tabs.
  const [oidcSavedAt, setOidcSavedAt] = useState<Date | null>(null);

  // Old links (#account, #tokens, #members) point at tabs that moved; hashes never reach
  // the server, so redirect here. Old tab names are rewritten to the current ones.
  useEffect(() => {
    let timer: number | undefined;
    const redirect = () => {
      const hash = window.location.hash.slice(1);
      const moved = MOVED[hash];
      const alias = TAB_ALIASES[hash];
      if (!moved && !alias) return;
      // Deferred, and through the router: the app router settles its own history entry
      // after this page's effects run, and a bare history.replaceState would be undone.
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        if (moved) router.replace(moved);
        else router.replace(`/settings#${alias}`, { scroll: false });
      }, 0);
    };
    redirect();
    window.addEventListener("hashchange", redirect);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("hashchange", redirect);
    };
  }, [router]);

  const visibleTabs = TABS.filter((item) => permissions.includes(item.permission));
  const activeTab = visibleTabs.some((item) => item.id === tab) ? tab : visibleTabs[0]?.id;

  return (
    <div className="space-y-6">
      <PageHeader
        title="Settings"
        description="How this installation works: how people sign in, installation-wide policies, the license, and the audit log."
      />

      {me.isLoading ? (
        <Skeleton className="h-64 rounded-xl" />
      ) : !activeTab ? (
        <Callout tone="neutral" title="Nothing to show">
          Your role cannot view installation settings. Ask an owner if you need access.
        </Callout>
      ) : (
        <Tabs value={activeTab} onValueChange={selectTab}>
          <TabsList aria-label="Settings sections">
            {visibleTabs.map((item) => (
              <TabsTrigger key={item.id} value={item.id}>
                {item.label}
              </TabsTrigger>
            ))}
          </TabsList>

          {permissions.includes("settings:write") ? (
            <TabsContent value="sign-in">
              <SignInTab savedAt={oidcSavedAt} onSaved={setOidcSavedAt} />
            </TabsContent>
          ) : null}
          <TabsContent value="policies">
            <PoliciesTab />
          </TabsContent>
          <TabsContent value="installation">
            <InstallationTab />
          </TabsContent>
          {permissions.includes("audit:read") ? (
            <TabsContent value="audit">
              <AuditTab />
            </TabsContent>
          ) : null}
        </Tabs>
      )}
    </div>
  );
}
