import { AuditTab } from "@/components/settings/audit-tab";
import { SettingsDetailPage } from "@/components/settings/detail-page";

export default function LogsPage() {
  return (
    <SettingsDetailPage
      title="Logs"
      description="Audit log of who changed what in this organization, newest first, with actor, target, request id and recorded metadata."
      permission="audit:read"
    >
      <AuditTab />
    </SettingsDetailPage>
  );
}
