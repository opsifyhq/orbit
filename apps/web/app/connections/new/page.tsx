"use client";

import { Suspense, useState } from "react";
import { useRouter, useSearchParams } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { type CommitAccess } from "@/components/resource-access-fields";
import { resourceSaveOutcome } from "@/lib/resource-save";
import { ConnectionForm } from "@/components/connections/connection-form";
import { LoadError } from "@/components/ui/load-error";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { createConnection, type ConnectionInput } from "@/lib/connections";
import { queryKeys, useConnectors } from "@/lib/queries";
import { validationDetails } from "@/lib/http";
import { errorMessage } from "@orbit/api-client";
import { RoleGate } from "@/components/role-gate";

function NewConnection() {
  const router = useRouter();
  const params = useSearchParams();
  const queryClient = useQueryClient();
  const connectors = useConnectors();
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);

  async function handleSubmit(input: ConnectionInput, commitAccess: CommitAccess) {
    setSubmitting(true);
    setServerIssues([]);
    try {
      const created = await createConnection(input);
      const accessSaved = await commitAccess(created.id);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: queryKeys.connections }),
        queryClient.invalidateQueries({ queryKey: queryKeys.connectors }),
      ]);
      const outcome = resourceSaveOutcome({
        mode: "create",
        saved: "Connection created",
        href: `/connections/${created.id}`,
        accessSaved,
      });
      toast[outcome.tone](outcome.message);
      if (outcome.href) router.push(outcome.href);
    } catch (error) {
      const details = validationDetails(error);
      setServerIssues(details);
      toast.error(details.length > 1 ? "Fix the highlighted sections" : errorMessage(error));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: "/connections", label: "Connections" }}
        title="New connection"
        description="An account ORBIT may use for one service. Agents get only the capabilities you allow here, and ORBIT enforces that."
      />
      {connectors.isLoading ? (
        <Skeleton className="h-96 rounded-xl" />
      ) : connectors.isError ? (
        <LoadError title="The connector catalogue could not be loaded" query={connectors} />
      ) : (
        <RoleGate permission="connections:write" action="add connections">
          <ConnectionForm
            connectors={connectors.data ?? []}
            initialConnector={params.get("connector") ?? undefined}
            submitLabel="Create connection"
            submitting={submitting}
            onSubmit={handleSubmit}
            cancelHref="/connections"
            serverIssues={serverIssues}
          />
        </RoleGate>
      )}
    </div>
  );
}

export default function NewConnectionPage() {
  return (
    <Suspense fallback={<Skeleton className="h-96 rounded-xl" />}>
      <NewConnection />
    </Suspense>
  );
}
