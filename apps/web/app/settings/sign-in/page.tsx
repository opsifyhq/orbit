"use client";

import { SettingsDetailPage } from "@/components/settings/detail-page";
import { useOidcSaved } from "@/components/settings/oidc-saved";
import { SignInTab } from "@/components/settings/sign-in-tab";

export default function SignInSettingsPage() {
  const [savedAt, setSavedAt] = useOidcSaved();
  return (
    <SettingsDetailPage
      title="Sign-in"
      description="How people sign in to this installation."
      // Reading the sign-in settings needs settings:write (GET /settings/oidc).
      permission="settings:write"
    >
      <SignInTab savedAt={savedAt} onSaved={setSavedAt} />
    </SettingsDetailPage>
  );
}
