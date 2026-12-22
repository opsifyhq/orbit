import { SettingsDetailPage } from "@/components/settings/detail-page";
import { InstallationTab } from "@/components/settings/installation-tab";

export default function InstallationSettingsPage() {
  return (
    <SettingsDetailPage
      title="License and installation"
      description="The version, the license and what this installation uses of it."
      permission="settings:read"
    >
      <InstallationTab />
    </SettingsDetailPage>
  );
}
