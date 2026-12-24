"use client";

import { useState } from "react";
import Link from "next/link";
import { useParams, useRouter } from "next/navigation";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Ellipsis, Pause, Pencil, Play, Send, Trash2 } from "lucide-react";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
import { DeliveryHistory } from "@/components/outputs/delivery-history";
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
import {
  OUTPUT_STATUS,
  deliveryReason,
  eventsLabel,
  kindLabel,
  outputInput,
  outputProblem,
  outputState,
} from "@/lib/output-meta";
import { deleteOutput, testOutput, updateOutput } from "@/lib/outputs";
import { partialAgents } from "@/lib/agent-list";
import { useAgentTeams, useAllAgents, useOutputs } from "@/lib/queries";
import { formatDateTime, plural, relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";
import { useResourceTitle } from "@/components/shell/use-resource-title";
import { ActionNotice } from "@/components/action-notice";
import { DocLink } from "@/components/access/policy/doc-link";
import { explainOutputIssue, explainSendTestError, type OutputProblem } from "@/lib/output-errors";
import { LoadFailure } from "@/components/load-failure";

export default function OutputPage() {
  const params = useParams<{ id: string }>();
  const outputId = params.id;
  const router = useRouter();
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  // Sending a test, editing, turning on or off and deleting need a role that can change settings.
  const canManage = useCan("settings:write");
  const outputs = useOutputs();
  const agents = useAllAgents();
  const teams = useAgentTeams();
  const output = outputs.data?.find((item) => item.id === outputId);
  useResourceTitle(output?.name, "Notifications");

  // A failed test stays on the page with its reason, and the status says so until a test
  // or a real message arrives. A toast would be gone before it was read.
  const [testProblem, setTestProblem] = useState<OutputProblem | null>(null);
  const [actionProblem, setActionProblem] = useState<{ title: string; message: string } | null>(null);
  const test = useMutation({
    mutationFn: () => testOutput(outputId),
    onMutate: () => setTestProblem(null),
    onSuccess: () => {
      toast.success("Test message sent");
      void queryClient.invalidateQueries({ queryKey: ["outputs"] });
    },
    onError: (error) => setTestProblem(explainSendTestError(errorMessage(error))),
  });
  const toggle = useMutation({
    mutationFn: (enabled: boolean) => updateOutput(outputId, outputInput(output!, { enabled })),
    onSuccess: (_result, enabled) => {
      toast.success(enabled ? "Notification turned on" : "Notification turned off");
      void queryClient.invalidateQueries({ queryKey: ["outputs"] });
    },
    onMutate: () => setActionProblem(null),
    onError: (error, enabled) =>
      setActionProblem({
        title: enabled ? "The notification was not turned on" : "The notification was not turned off",
        message: explainOutputIssue("", errorMessage(error)).message,
      }),
  });
  const remove = useMutation({
    mutationFn: () => deleteOutput(outputId),
    onSuccess: async () => {
      toast.success("Notification deleted");
      await queryClient.invalidateQueries({ queryKey: ["outputs"] });
      router.push("/outputs");
    },
    onMutate: () => setActionProblem(null),
    onError: (error) =>
      setActionProblem({ title: "The notification was not deleted", message: explainOutputIssue("", errorMessage(error)).message }),
  });

  if (outputs.isLoading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-96 rounded-xl" />
      </div>
    );
  }
  if (!output) {
    return (
      <LoadFailure
        noun="notification"
        error={outputs.error}
        // The list loaded without it: deleted, or not visible to this caller.
        status={outputs.isSuccess ? 404 : undefined}
        back={{ href: "/outputs", label: "Back to notifications" }}
        onRetry={() => void outputs.refetch()}
        retrying={outputs.isFetching}
      />
    );
  }

  const data = output;
  const problem = outputProblem(data);
  const needsCredential = problem === "No webhook URL" || problem === "No bot token";
  const lastReason = data.lastDelivery ? deliveryReason(data.lastDelivery) : null;
  const agentIds = data.agentIds?.length
    ? data.agentIds
    : data.agentId
      ? [data.agentId]
      : [];
  const linkedAgents = agentIds
    .map((id) => agents.data?.items.find((item) => item.id === id))
    .filter((item): item is NonNullable<typeof item> => Boolean(item));
  const team = data.teamId ? teams.data?.find((item) => item.id === data.teamId) : undefined;
  const appliesTo = data.teamId ? (
    team ? (
      <Link href={`/agent-teams/${team.id}`} className="font-medium text-primary underline-offset-4 hover:underline">
        {team.name}
      </Link>
    ) : (
      "An agent team you cannot see"
    )
  ) : linkedAgents.length ? (
    <span className="inline-flex flex-wrap gap-x-2 gap-y-0.5">
      {linkedAgents.map((agent) => (
        <Link
          key={agent.id}
          href={`/agents/${agent.id}`}
          className="font-medium text-primary underline-offset-4 hover:underline"
        >
          {agent.name}
        </Link>
      ))}
    </span>
  ) : agentIds.length ? (
    agents.isSuccess && !partialAgents(agents.data) ? "Agents you cannot see" : plural(agentIds.length, "agent")
  ) : (
    "Every agent"
  );

  async function confirmDelete() {
    const ok = await confirm({
      title: `Delete ${data.name}?`,
      description: "Messages stop and the stored credential is removed. This cannot be undone.",
      confirmLabel: "Delete notification",
      destructive: true,
    });
    if (ok) remove.mutate();
  }

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: "/outputs", label: "Notifications" }}
        title={data.name}
        description={`${kindLabel(data.kind)} · ${data.teamId ? "one message per team run" : "one message per run"}`}
        meta={
          <>
            <Status
              meta={
                testProblem && outputState(data) === "sending"
                  ? { label: "Test failed", tone: "danger", shape: "cross" }
                  : OUTPUT_STATUS[outputState(data)]
              }
            />
            <span className="text-[13px] text-muted-foreground">Updated {relativeTime(data.updatedAt)}</span>
          </>
        }
        actions={
          !canManage.allowed ? undefined : (
          <>
            <Button
              variant="outline"
              onClick={() => test.mutate()}
              loading={test.isPending}
              disabled={!data.hasWebhook}
              title={data.hasWebhook ? undefined : "Add a credential first"}
            >
              <Send /> Send test
            </Button>
            <Button asChild variant="outline">
              <Link href={`/outputs/${data.id}/edit`}>
                <Pencil /> Edit
              </Link>
            </Button>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="outline" size="icon" aria-label="More actions">
                  <Ellipsis />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuItem onSelect={() => toggle.mutate(!data.enabled)} disabled={toggle.isPending}>
                  {data.enabled ? (
                    <>
                      <Pause /> Turn off
                    </>
                  ) : (
                    <>
                      <Play /> Turn on
                    </>
                  )}
                </DropdownMenuItem>
                <DropdownMenuSeparator />
                <DropdownMenuItem destructive onSelect={() => void confirmDelete()}>
                  <Trash2 /> Delete notification
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </>
          )
        }
      />

      {actionProblem ? (
        <ActionNotice title={actionProblem.title} onDismiss={() => setActionProblem(null)}>
          {actionProblem.message}
        </ActionNotice>
      ) : null}

      {testProblem ? (
        <ActionNotice
          title="The test message did not arrive"
          onRetry={canManage.allowed ? () => test.mutate() : undefined}
          retryLabel="Send test again"
          retrying={test.isPending}
          onDismiss={() => setTestProblem(null)}
        >
          {testProblem.message}
          {testProblem.check ? ` ${testProblem.check}` : ""}
          {testProblem.refused ? (
            <>
              {" "}
              <DocLink doc="guide/troubleshooting#an-address-is-refused-by-the-outbound-policy">
                How an address is allowed
              </DocLink>
            </>
          ) : null}
        </ActionNotice>
      ) : null}

      {problem ? (
        <Callout
          tone="warning"
          title={
            needsCredential
              ? `This notification has no ${data.kind === "telegram" ? "bot token" : "webhook URL"}`
              : "No events are chosen"
          }
          action={
            canManage.allowed ? (
              <Button asChild size="sm" variant="outline">
                <Link href={`/outputs/${data.id}/edit#${needsCredential ? "destination" : "trigger"}`}>Fix</Link>
              </Button>
            ) : undefined
          }
        >
          It cannot send anything until this is fixed.
        </Callout>
      ) : outputState(data) === "failing" && data.lastDelivery ? (
        <Callout
          tone="danger"
          title={`The last message did not arrive${lastReason ? ` (${lastReason})` : ""}`}
          action={
            canManage.allowed ? (
              <Button asChild size="sm" variant="outline">
                <Link href={`/outputs/${data.id}/edit#destination`}>Check the destination</Link>
              </Button>
            ) : undefined
          }
        >
          {data.lastDelivery.status === "dead"
            ? "ORBIT retried five times and gave up."
            : "The destination refused it, so ORBIT did not retry."}{" "}
          {canManage.allowed
            ? "Fix the destination credential or the receiving end, then use Send test."
            : "The destination credential or the receiving end needs fixing. Ask an Owner."}
        </Callout>
      ) : !data.enabled ? (
        <Callout
          tone="info"
          title="This notification is off"
          action={
            canManage.allowed ? (
              <Button size="sm" variant="outline" onClick={() => toggle.mutate(true)} loading={toggle.isPending}>
                Turn on
              </Button>
            ) : undefined
          }
        >
          Runs that finish while it is off are not sent later.
        </Callout>
      ) : null}

      <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_20rem] lg:items-start [&>*]:min-w-0">
        <div className="space-y-6">
          <Card>
            <CardHeader>
              <CardTitle>What it sends</CardTitle>
              <p className="text-[13px] text-muted-foreground">
                ORBIT writes a summary of the run: its task and up to 3,000 characters of its output or error.
              </p>
            </CardHeader>
            <CardContent className="space-y-4">
              <DescriptionList
                items={[
                  { label: "Applies to", value: appliesTo },
                  { label: "Sends when a run", value: eventsLabel(data.events) },
                ]}
              />
              <div className="space-y-1.5">
                <p className="text-[13px] font-medium">Note under the summary</p>
                {data.template ? (
                  <p className="whitespace-pre-wrap rounded-lg border bg-subtle p-3 text-[13px]">{data.template}</p>
                ) : (
                  <p className="text-[13px] text-muted-foreground">
                    None.
                    {canManage.allowed ? (
                      <>
                        {" "}
                        <Link href={`/outputs/${data.id}/edit#message`} className="font-medium text-primary underline-offset-4 hover:underline">
                          Add a note
                        </Link>
                      </>
                    ) : null}
                  </p>
                )}
              </div>
            </CardContent>
          </Card>
          <DeliveryHistory outputId={data.id} />
        </div>

        <Card>
          <CardHeader>
            <CardTitle>Details</CardTitle>
          </CardHeader>
          <CardContent>
            <DescriptionList
              items={[
                { label: "Destination", value: kindLabel(data.kind) },
                {
                  label: data.kind === "telegram" ? "Bot token" : "Webhook URL",
                  value: data.hasWebhook ? "Stored, encrypted" : "Not set",
                },
                ...(data.kind === "telegram"
                  ? [
                      { label: "Chat id", value: data.chatId ?? "Not set" },
                      ...(data.messageThreadId ? [{ label: "Topic id", value: data.messageThreadId }] : []),
                    ]
                  : []),
                { label: "Created", value: formatDateTime(data.createdAt) },
                { label: "Updated", value: formatDateTime(data.updatedAt) },
              ]}
            />
          </CardContent>
        </Card>
      </div>
    </div>
  );
}
