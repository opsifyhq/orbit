"use client";

import { useEffect, useState } from "react";
import { Copy, Network } from "lucide-react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { copyText } from "@/lib/browser";
import { agentCardPath, setAgentA2a, setTeamA2a } from "@/lib/a2a";
import { queryKeys } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";

/** Publish an agent/team as an A2A server and show its Agent Card URL. */
export function A2aPublish({
  kind,
  id,
  enabled: initialEnabled,
  canManage,
}: {
  kind: "agent" | "team";
  id: string;
  enabled: boolean;
  /** The agent's own `canManage`; a team has none. */
  canManage?: boolean;
}) {
  const queryClient = useQueryClient();
  // Publishing an agent changes the agent; publishing a team is an installation setting.
  const canPublish = useCan(kind === "agent" ? "agents:write" : "settings:write", canManage);
  const [enabled, setEnabled] = useState(initialEnabled);
  const [cardUrl, setCardUrl] = useState("");
  useEffect(() => setEnabled(initialEnabled), [initialEnabled]);
  const publish = useMutation({
    mutationFn: (next: boolean) =>
      kind === "agent" ? setAgentA2a(id, next) : setTeamA2a(id, next),
    onSuccess: (publication) => {
      setEnabled(publication.enabled);
      setCardUrl(publication.cardUrl);
      toast.success(publication.enabled ? "Published as an A2A agent" : "A2A publishing disabled");
      void queryClient.invalidateQueries({
        queryKey: kind === "agent" ? queryKeys.agent(id) : queryKeys.agentTeam(id),
      });
    },
    onError: (error) => toast.error(`A2A publishing failed: ${errorMessage(error)}`),
  });

  // Only publishing returns the full URL; after a reload show the path the card is served at.
  const shown = cardUrl || agentCardPath(kind, id);

  async function copyCard() {
    if (await copyText(shown)) toast.success(cardUrl ? "Agent Card URL copied" : "Agent Card path copied");
    else toast.error("Copying is not available in this browser");
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle as="h2">A2A</CardTitle>
      </CardHeader>
      <CardContent className="space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p className="text-[13px] text-muted-foreground">
            Let another agent system start this {kind === "agent" ? "agent" : "team"}. It uses A2A, the agent-to-agent protocol. Requests still use the caller&apos;s ORBIT permissions.
          </p>
          <Badge variant={enabled ? "success" : "secondary"}>{enabled ? "Published" : "Not published"}</Badge>
        </div>
        {enabled ? (
          <div className="space-y-1.5">
            <div className="flex flex-wrap items-center gap-2">
              <code className="min-w-0 flex-1 break-all rounded-md border bg-subtle px-2 py-1.5 text-xs">
                {shown}
              </code>
              <Button type="button" size="sm" variant="outline" onClick={() => void copyCard()}>
                <Copy /> Copy
              </Button>
            </div>
            {cardUrl ? null : (
              <p className="text-[13px] text-muted-foreground">
                The Agent Card&apos;s path on ORBIT&apos;s public API address.
              </p>
            )}
          </div>
        ) : null}
        {canPublish.allowed ? (
          <Button
            type="button"
            size="sm"
            variant="outline"
            loading={publish.isPending}
            onClick={() => publish.mutate(!enabled)}
          >
            <Network /> {enabled ? "Unpublish A2A" : "Publish as A2A"}
          </Button>
        ) : canPublish.loading ? null : (
          <p className="text-[13px] text-muted-foreground">
            {canPublish.reason(kind === "agent" ? "publish agents over A2A" : "publish agent teams over A2A")}
          </p>
        )}
      </CardContent>
    </Card>
  );
}
