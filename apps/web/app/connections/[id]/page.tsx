"use client";

import Link from "next/link";
import { useParams, useRouter } from "next/navigation";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Download, Ellipsis, Pencil, PlugZap, Trash2 } from "lucide-react";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
import { exportResource } from "@/components/export-resource-button";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { DescriptionList } from "@/components/ui/description-list";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { Status } from "@/components/ui/status";
import { api } from "@/lib/api";
import { connectionStatus, useConnection, type Capability } from "@/lib/connections";
import { credentialOptional, EFFECT_NAME, EFFECT_ORDER, effectGroup } from "@/lib/connection-list";
import { refusedCapabilities } from "@/lib/connection-usage-meta";
import { connectionUsageSummary, kindWord, useConnectionUsage } from "@/lib/connection-usage";
import { request } from "@/lib/http";
import { capabilityLabel, effectLabel, humanizeIdentifier } from "@/lib/presentation";
import { queryKeys, unwrap, useConnectors } from "@/lib/queries";
import { formatDateTime, relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";
import { deleteFailureMessage } from "@/lib/delete-impact";
import { describeLimit } from "@/lib/connection-config";
import { useResourceTitle } from "@/components/shell/use-resource-title";
import { LoadFailure } from "@/components/load-failure";

function configValue(value: unknown): string {
  if (value === null || value === undefined || value === "") return "—";
  return typeof value === "object" ? JSON.stringify(value) : String(value);
}

export default function ConnectionPage() {
  const params = useParams<{ id: string }>();
  const connectionId = params.id;
  const router = useRouter();
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  // Test, edit and remove are for roles that manage connections. Who may use this one may
  // test it; changing it takes more.
  const connection = useConnection(connectionId);
  const canWrite = useCan("connections:write", connection.data?.canManage);
  const canTest = useCan("connections:write", connection.data?.canUse, "use");
  const connectors = useConnectors();
  useResourceTitle(connection.data?.name, "Connections");

  const test = useMutation({
    mutationFn: () =>
      request<{ supported: boolean; ok: boolean; latencyMs: number; message: string }>(
        `/api/v1/connections/${connectionId}/test`,
        { method: "POST" },
      ),
    onSuccess: (result) => {
      // No probe for this connector: nothing was contacted and nothing changed.
      if (!result.supported) toast.info(result.message);
      else if (result.ok) toast.success(`${result.message} (${result.latencyMs} ms)`);
      else toast.error(`Test failed: ${result.message}`);
      void queryClient.invalidateQueries({ queryKey: queryKeys.connections });
    },
    onError: (error) => toast.error(`Test failed: ${errorMessage(error)}`),
  });

  const remove = useMutation({
    mutationFn: async () =>
      unwrap(await api.DELETE("/api/v1/connections/{connection_id}", { params: { path: { connection_id: connectionId } } })),
    onSuccess: async () => {
      toast.success("Connection removed");
      await queryClient.invalidateQueries({ queryKey: queryKeys.connections });
      router.push("/connections");
    },
    onError: (error) => toast.error(deleteFailureMessage("connection", error, errorMessage(error))),
  });

  if (connection.isLoading) {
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

  const data = connection.data;
  const connector = connectors.data?.find((item) => item.slug === data.connectorSlug);
  const capabilities = (connector?.capabilities ?? []) as Capability[];
  const byId = new Map(capabilities.map((cap) => [cap.id, cap]));
  const config = (data.config ?? {}) as Record<string, unknown>;
  const configEntries = Object.entries(describeLimit(data.connectorSlug, config));

  async function confirmRemove() {
    const ok = await confirm({
      title: `Remove connection ${data.name}?`,
      description: "Its stored credential is deleted. This cannot be undone. A connection that agents, agent teams, variable sets or worker setups still use is not removed; you are told which ones.",
      confirmLabel: "Remove connection",
      destructive: true,
    });
    if (ok) remove.mutate();
  }

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: "/connections", label: "Connections" }}
        title={data.name}
        description={connector?.description ? `${data.connectorName}: ${connector.description}` : data.connectorName}
        meta={
          <>
            <Status meta={connectionStatus(data)} />
            <span className="text-[13px] text-muted-foreground">
              {data.lastCheckedAt ? `Checked ${relativeTime(data.lastCheckedAt)}` : "Never checked"}
            </span>
          </>
        }
        actions={
          <>
            {canTest.allowed ? (
              <Button variant="outline" onClick={() => test.mutate()} loading={test.isPending}>
                <PlugZap /> Test
              </Button>
            ) : null}
            {canWrite.allowed ? (
              <Button asChild variant="outline">
                <Link href={`/connections/${data.id}/edit`}>
                  <Pencil /> Edit
                </Link>
              </Button>
            ) : null}
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="outline" size="icon" aria-label="More actions">
                  <Ellipsis />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuItem onSelect={() => void exportResource("connections", data.id, data.name)}>
                  <Download /> Export as YAML
                </DropdownMenuItem>
                {canWrite.allowed ? (
                  <>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem destructive onSelect={() => void confirmRemove()}>
                      <Trash2 /> Remove connection
                    </DropdownMenuItem>
                  </>
                ) : null}
              </DropdownMenuContent>
            </DropdownMenu>
          </>
        }
      />

      {canTest.notMine ? (
        <p className="text-[13px] text-muted-foreground">{canTest.reason("test this connection")}</p>
      ) : null}

      {data.status === "expired" || data.status === "revoked" ? (
        <Callout
          tone="danger"
          title={data.status === "revoked" ? "The credential was revoked" : "The credential expired"}
          action={
            canWrite.allowed ? (
              <Button asChild size="sm" variant="outline">
                <Link href={`/connections/${data.id}/edit#account`}>Replace credential</Link>
              </Button>
            ) : undefined
          }
        >
          Agents cannot use this connection until its credential is replaced.
        </Callout>
      ) : null}
      {data.status === "error" ? (
        <Callout tone="warning" title="The last check failed">
          {data.lastCheckMessage ? (
            <span className="mb-1 block font-mono text-xs text-foreground">{data.lastCheckMessage}</span>
          ) : null}
          Agents can still use this connection: the check runs from the ORBIT API, which may not
          reach what your workers reach.
          {canWrite.allowed ? (
            <>
              {" "}
              If the URL or credential is wrong, fix it in Edit and run <span className="font-medium">Test</span> again.
            </>
          ) : null}
        </Callout>
      ) : null}
      {!data.hasCredential && !connectors.isLoading && !credentialOptional(connector?.auth) ? (
        <Callout
          tone="warning"
          title="No credential stored"
          action={
            canWrite.allowed ? (
              <Button asChild size="sm" variant="outline">
                <Link href={`/connections/${data.id}/edit#account`}>Add one</Link>
              </Button>
            ) : undefined
          }
        >
          Most services refuse requests without one.
        </Callout>
      ) : null}

      <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_20rem] lg:items-start [&>*]:min-w-0">
        <Card>
          <CardHeader>
            <CardTitle>What agents may do</CardTitle>
            <p className="text-[13px] text-muted-foreground">
              {data.scopes.length
                ? "ORBIT refuses anything else an agent tries through this connection. An agent also needs the capability on its own list; its autonomy level and approvals decide the rest."
                : "This connection sets no limit of its own. Each agent's own list, its autonomy level and approvals decide."}
            </p>
          </CardHeader>
          <CardContent className="space-y-5">
            {data.scopes.length ? (
              // Riskiest first; a capability the catalogue does not describe is never shown as read only.
              EFFECT_ORDER.map((group) => {
                const scopes = connectors.isSuccess
                  ? data.scopes.filter((scope) => effectGroup(byId.get(scope)?.effect) === group)
                  : group === "unknown"
                    ? data.scopes
                    : [];
                if (!scopes.length) return null;
                return (
                  <div key={group} className="space-y-2">
                    <p className="text-[13px] font-medium first-letter:uppercase">
                      {connectors.isSuccess ? EFFECT_NAME[group] : "Allowed"}{" "}
                      <span className="tabular font-normal text-muted-foreground">{scopes.length}</span>
                    </p>
                    <ul className="flex flex-wrap gap-1.5">
                      {scopes.map((scope) => {
                        const cap = byId.get(scope);
                        return (
                          <li key={scope}>
                            <Badge
                              variant={group === "read" ? "secondary" : group === "unknown" ? "outline" : "warning"}
                              title={`${scope}${cap ? ` · ${effectLabel(cap.effect)}` : ""}`}
                            >
                              {cap?.name ?? capabilityLabel(scope)}
                            </Badge>
                          </li>
                        );
                      })}
                    </ul>
                  </div>
                );
              })
            ) : (
              <p className="text-[13px] text-muted-foreground">
                No limit chosen.
                {canWrite.allowed ? (
                  <>
                    {" "}
                    <Link href={`/connections/${data.id}/edit#capabilities`} className="font-medium text-primary underline-offset-4 hover:underline">
                      Set a limit
                    </Link>
                    .
                  </>
                ) : null}
              </p>
            )}
            {capabilities.length && data.scopes.length ? (
              <p className="text-xs text-muted-foreground">
                {data.scopes.length} of {capabilities.length} capabilities of {data.connectorName} allowed.
              </p>
            ) : null}
          </CardContent>
        </Card>

        <div className="space-y-6">
          <UsedByCard connectionId={data.id} allowed={data.scopes} nameOf={(id) => byId.get(id)?.name ?? capabilityLabel(id)} />
          <Card>
            <CardHeader>
              <CardTitle>Details</CardTitle>
            </CardHeader>
            <CardContent>
              <DescriptionList
                items={[
                  { label: "Service", value: data.connectorName },
                  { label: "Credential", value: data.hasCredential ? "Stored, encrypted" : "Not set" },
                  ...configEntries.map(([key, value]) => ({ label: humanizeIdentifier(key), value: configValue(value), mono: true })),
                  { label: "Last check", value: data.lastCheckedAt ? formatDateTime(data.lastCheckedAt) : "Never" },
                  { label: "Created", value: formatDateTime(data.createdAt) },
                  { label: "Updated", value: formatDateTime(data.updatedAt) },
                ]}
              />
            </CardContent>
          </Card>
        </div>
      </div>
    </div>
  );
}

/** What would stop this connection being removed: the same list the delete check uses. */
function UsedByCard({
  connectionId,
  allowed,
  nameOf,
}: {
  connectionId: string;
  allowed: string[];
  nameOf: (capability: string) => string;
}) {
  const usage = useConnectionUsage();
  const used = usage.usersOf(connectionId);
  return (
    <Card>
      <CardHeader>
        <CardTitle>Used by</CardTitle>
      </CardHeader>
      <CardContent className="space-y-2 text-[13px]">
        {!usage.isKnown ? (
          usage.isError ? (
            <p className="text-muted-foreground">
              Usage could not be loaded.{" "}
              <button type="button" onClick={usage.refetch} className="font-medium text-primary underline-offset-4 hover:underline">
                Try again
              </button>
            </p>
          ) : (
            <Skeleton className="h-10" />
          )
        ) : used.users.length || used.hidden ? (
          <>
            <ul className="space-y-1.5">
              {used.users.map((user) => {
                const refused = refusedCapabilities(user.capabilities ?? [], allowed);
                return (
                  <li key={`${user.kind}-${user.id}`}>
                    <div className="flex min-w-0 items-baseline justify-between gap-3">
                      {user.href ? (
                        <Link href={user.href} className="truncate font-medium underline-offset-4 hover:underline">
                          {user.name}
                        </Link>
                      ) : (
                        <span className="truncate font-medium">{user.name}</span>
                      )}
                      <span className="shrink-0 text-xs text-muted-foreground first-letter:uppercase">{kindWord(user.kind)}</span>
                    </div>
                    {refused.length ? (
                      <p className="text-xs text-warning">Asks for more than allowed: {refused.map(nameOf).join(", ")}</p>
                    ) : null}
                  </li>
                );
              })}
            </ul>
            {used.hidden ? (
              <p className="text-xs text-muted-foreground">
                {used.hidden} more you cannot see. Ask an admin before removing this connection.
              </p>
            ) : null}
            <p className="text-xs text-muted-foreground">
              {connectionUsageSummary(used)}. Remove it there before removing the connection.
            </p>
          </>
        ) : (
          <p className="text-muted-foreground">
            Not used by any agent, agent team, variable set, worker setup or responsibility.
          </p>
        )}
      </CardContent>
    </Card>
  );
}
