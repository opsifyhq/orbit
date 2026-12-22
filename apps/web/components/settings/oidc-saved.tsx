"use client";

import { createContext, useContext, useState, type ReactNode } from "react";

type OidcSaved = [savedAt: Date | null, setSavedAt: (at: Date) => void];

const OidcSavedContext = createContext<OidcSaved>([null, () => {}]);

/**
 * When the sign-in settings were last saved. Kept above the settings pages, so "restart the
 * API" is still said after a look at another settings page.
 */
export function OidcSavedProvider({ children }: { children: ReactNode }) {
  const [savedAt, setSavedAt] = useState<Date | null>(null);
  return <OidcSavedContext.Provider value={[savedAt, setSavedAt]}>{children}</OidcSavedContext.Provider>;
}

export function useOidcSaved(): OidcSaved {
  return useContext(OidcSavedContext);
}
