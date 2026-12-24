"use client";

import { useEffect } from "react";
import { useRouter } from "next/navigation";

import { SettingsDetailPage } from "@/components/settings/detail-page";
import { GeneralTab } from "@/components/settings/general-tab";
import { settingsHashTarget } from "@/lib/settings-links";

export default function SettingsPage() {
  const router = useRouter();

  // Links from when the settings were tabs of this page (#sign-in, #tokens, #members).
  // Hashes never reach the server, so redirect here.
  useEffect(() => {
    let timer: number | undefined;
    const redirect = () => {
      const target = settingsHashTarget(window.location.hash.slice(1));
      if (!target) return;
      // Deferred, and through the router: the app router settles its own history entry
      // after this page's effects run, and a bare history.replaceState would be undone.
      window.clearTimeout(timer);
      timer = window.setTimeout(() => router.replace(target), 0);
    };
    redirect();
    window.addEventListener("hashchange", redirect);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("hashchange", redirect);
    };
  }, [router]);

  return (
    <SettingsDetailPage
      title="General settings"
      description="What applies to the whole installation: the default harness, tool call policies and change review."
      permission="settings:read"
    >
      <GeneralTab />
    </SettingsDetailPage>
  );
}
