import type { ReactNode } from "react";

import { OidcSavedProvider } from "@/components/settings/oidc-saved";

export default function SettingsLayout({ children }: { children: ReactNode }) {
  return <OidcSavedProvider>{children}</OidcSavedProvider>;
}
