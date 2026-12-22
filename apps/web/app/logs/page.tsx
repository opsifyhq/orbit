import { AuditTab } from "@/components/settings/audit-tab";
import { SettingsDetailPage } from "@/components/settings/detail-page";

export default function LogsPage() {
  return (
    <SettingsDetailPage
      title="Audit log"
      description="Who changed what in this organization and what agents did outside it, newest first. Details has the full record."
      permission="audit:read"
    >
      <AuditTab />
    </SettingsDetailPage>
  );
}
