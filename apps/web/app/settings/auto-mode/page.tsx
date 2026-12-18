import { AutoModeSection } from "@/components/settings/auto-mode-section";
import { SettingsDetailPage } from "@/components/settings/detail-page";

export default function AutoModeSettingsPage() {
  return (
    <SettingsDetailPage
      title="Auto mode"
      description="Optional control-plane decision model for tool calls in the default-ask band. It can never weaken platform deny rules or explicit tool policies."
      permission="settings:read"
      back={{ href: "/settings#general", label: "General settings" }}
    >
      <AutoModeSection />
    </SettingsDetailPage>
  );
}
