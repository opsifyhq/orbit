"use client";

import { useState } from "react";
import { useParams, useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { type CommitAccess } from "@/components/resource-access-fields";
import { resourceSaveOutcome } from "@/lib/resource-save";
import { ConnectionForm } from "@/components/connections/connection-form";
import { LoadError } from "@/components/ui/load-error";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { LoadFailure } from "@/components/load-failure";
import { updateConnection, useConnection, type ConnectionInput } from "@/lib/connections";
import { toastSaveFailure } from "@/lib/save-failure";
import { queryKeys, useConnectors } from "@/lib/queries";
import { validationDetails } from "@/lib/http";
import { RoleGate } from "@/components/role-gate";
import { useEditStart } from "@/lib/use-edit-start";

export default function EditConnectionPage() {
  const params = useParams<{ id: string }>();
  // Keyed by id: moving from one edit page to another (the command palette does this
  // without a full navigation) must start a fresh editor, never carry the previous
  // object's form state or starting version into a save on this one.
  return <EditConnectionEditor key={params.id} connectionId={params.id} />;
}

function EditConnectionEditor({ connectionId }: { connectionId: string }) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const connection = useConnection(connectionId);
  const connectors = useConnectors();
  const startedFrom = useEditStart(connection.data?.updatedAt);
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);

  if (connection.isLoading || connectors.isLoading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-96 rounded-xl" />
      </div>
    );
  }
  if (!connection.data) {
    return (
      <LoadFailure
        noun="connection"
        error={connection.error}
        // The list loaded without it: deleted, or not visible to this caller.
        status={connection.isSuccess ? 404 : undefined}
        back={{ href: "/connections", label: "Back to connections" }}
        onRetry={() => void connection.refetch()}
        retrying={connection.isFetching}
      />
    );
  }

  async function handleSubmit(input: ConnectionInput, commitAccess: CommitAccess) {
    setSubmitting(true);
    setServerIssues([]);
    try {
      await updateConnection(connectionId, input, startedFrom.current);
      const accessSaved = await commitAccess();
      await queryClient.invalidateQueries({ queryKey: queryKeys.connections });
      startedFrom.current = null;
      const outcome = resourceSaveOutcome({
        saved: "Connection saved",
        href: `/connections/${connectionId}`,
        accessSaved,
      });
      toast[outcome.tone](outcome.message);
      if (outcome.href) router.push(outcome.href);
    } catch (error) {
      const details = validationDetails(error);
      setServerIssues(details);
      toastSaveFailure(error, details);
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: `/connections/${connectionId}`, label: connection.data.name }}
        title={`Edit ${connection.data.name}`}
        description="Changes apply to every agent and team that uses this connection from their next run."
      />
      <RoleGate permission="connections:write" canManage={connection.data?.canManage} action="edit this connection">
        {connectors.data ? (
          <ConnectionForm
            connection={connection.data}
            connectors={connectors.data}
            submitLabel="Save changes"
            submitting={submitting}
            onSubmit={handleSubmit}
            cancelHref={`/connections/${connectionId}`}
            serverIssues={serverIssues}
          />
        ) : (
          <LoadError title="The connector catalogue could not be loaded" query={connectors} />
        )}
      </RoleGate>
    </div>
  );
}
