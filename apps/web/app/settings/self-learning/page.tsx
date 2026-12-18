import { SelfLearningSettingsSection } from "@/components/settings/self-learning-settings-section";
import { SettingsDetailPage } from "@/components/settings/detail-page";

export default function SelfLearningSettingsPage() {
  return (
    <SettingsDetailPage
      title="Self-learning"
      description="Analyze completed runs for repeated or failed tool calls and propose instruction-only improvements. Disabled by default; never grants tools, connectors, autonomy or approvals."
      permission="settings:read"
      back={{ href: "/settings#general", label: "General settings" }}
    >
      <SelfLearningSettingsSection />
    </SettingsDetailPage>
  );
}
