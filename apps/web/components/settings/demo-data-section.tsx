"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { useCan } from "@/components/role-gate";
import { LearnMore } from "@/components/settings/shared";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { Section } from "@/components/ui/section";
import {
  demoContents,
  demoDataQueryKey,
  removalSentence,
  type DemoData,
  type DemoRemoval,
} from "@/lib/demo-data";
import { request } from "@/lib/http";

/**
 * The demo agents and the demo connection a fresh installation is seeded with, and one
 * button that removes exactly those. Shown only while demo data exists.
 */
export function DemoDataSection() {
  const read = useCan("settings:read");
  // Removing the demo deletes agents and a connection, so the platform asks for all three.
  const settings = useCan("settings:write");
  const agents = useCan("agents:write");
  const connections = useCan("connections:write");
  const write = [settings, agents, connections].find((can) => !can.allowed) ?? settings;
  const confirm = useConfirm();
  const queryClient = useQueryClient();
  const demo = useQuery({
    queryKey: demoDataQueryKey,
    queryFn: () => request<DemoData>("/api/v1/settings/demo"),
    enabled: read.allowed,
  });
  const remove = useMutation({
    mutationFn: () => request<DemoRemoval>("/api/v1/settings/demo", { method: "DELETE" }),
    onSuccess: (removal) => {
      toast.success(removalSentence(removal));
      // Agents, runs, approvals and connections all changed.
      void queryClient.invalidateQueries();
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  if (!read.allowed || !demo.data?.present) return null;
  const data = demo.data;
  const names = [...data.agents, ...data.connections].map((item) => item.name);

  async function removeDemo() {
    const confirmed = await confirm({
      title: "Remove the demo data?",
      description: `This removes ${demoContents(data)}. Changes you made to these agents go with them; nothing else you made is removed. It cannot be undone.`,
      confirmLabel: "Remove demo data",
      destructive: true,
    });
    if (confirmed) remove.mutate();
  }

  return (
    <Section
      title="Demo data"
      description={
        <>
          This installation was seeded with demo agents that run without a model or an account.
          Their names start with &quot;Demo&quot;. <LearnMore doc="guide/approvals#try-it-with-the-demo" />
        </>
      }
    >
      <Card className="flex flex-col gap-3 p-4 sm:flex-row sm:items-center sm:justify-between">
        <p className="min-w-0 text-[13px] text-muted-foreground">{names.join(", ")}</p>
        {write.allowed ? (
          <Button
            variant="destructive"
            className="shrink-0"
            loading={remove.isPending}
            onClick={() => void removeDemo()}
          >
            Remove demo data
          </Button>
        ) : (
          <p className="text-[13px] text-muted-foreground">{write.reason("remove the demo data")}</p>
        )}
      </Card>
    </Section>
  );
}
