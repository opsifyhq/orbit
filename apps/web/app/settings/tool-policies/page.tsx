import { SettingsDetailPage } from "@/components/settings/detail-page";
import { ToolRulesSection } from "@/components/settings/tool-rules-section";

export default function ToolPoliciesSettingsPage() {
  return (
    <SettingsDetailPage
      title="Tool policies"
      description="Rules that ask for approval before a tool call, or refuse it, whatever the agent's autonomy level allows. A rule can only make a decision stricter."
      permission="settings:read"
      back={{ href: "/settings", label: "General settings" }}
    >
      <ToolRulesSection />
    </SettingsDetailPage>
  );
}
