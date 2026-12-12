"use client";

import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { unwrap, useWorkerProfiles } from "@/lib/queries";
import { Callout } from "@/components/ui/callout";
import { Select } from "@/components/ui/select";

const decisions = { allow: "Allowed", deny: "Denied", require_approval: "Approval required" };

export function GithubPreview({ agentId, teamId, autoApprove }: {
  agentId?: string;
  teamId?: string;
  autoApprove?: boolean;
}) {
  const [profile, setProfile] = useState("");
  const profiles = useWorkerProfiles();
  const body = { agentId, teamId, autoApprove, profileId: profile || undefined };
  const preview = useQuery({
    queryKey: ["github-preview", body],
    queryFn: async () => unwrap(await api.POST("/api/v1/github-preview", { body })),
    retry: false,
  });
  return (
    <section className="min-w-0 space-y-2 break-words rounded-lg border p-3 text-sm" aria-label="GitHub permissions">
      <h3 className="font-medium">GitHub permissions</h3>
      {profiles.data?.length ? (
        <label className="block space-y-1">
          <span>Compare worker profiles</span>
          <Select value={profile} onChange={(event) => setProfile(event.target.value)} className="w-full min-w-0">
            <option value="">Run defaults</option>
            {profiles.data.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
          </Select>
        </label>
      ) : null}
      {preview.isFetching ? <p role="status">Checking permissions…</p> : preview.isError ? (
        <Callout tone="warning" title="Permissions unavailable">
          Check access to the agent, connections and worker profile before starting.
        </Callout>
      ) : preview.data?.map((row, index) => (
        <div key={index} className="space-y-2 [overflow-wrap:anywhere]">
          <p className="font-medium">{row.agent} · {row.profile ?? "Worker unknown"}</p>
          <p>{!row.bound ? "No GitHub broker tools bound" : row.repositories.length
            ? "Repository scope · " + row.repositories.join(", ")
            : "No repository allowlist on this connection"}</p>
          <dl>
            {([["Read issue", row.readIssue], ["Push branch", row.push], ["Create PR", row.createPr]] as const).map(([label, value]) => (
              <div key={label} className="flex flex-wrap justify-between gap-x-2">
                <dt>{label}</dt><dd className="font-medium">{decisions[value]}</dd>
              </div>
            ))}
          </dl>
          {row.directCli === false ? <p>Direct GitHub CLI token injection off.</p> : (
            <Callout tone="warning" title={row.directCli ? "Direct CLI credentials enabled" : "CLI exposure unknown until placement"}>
              Direct credentials can bypass broker restrictions, approvals and audit. Disable GitHub CLI credentials on the worker profile before starting.
            </Callout>
          )}
        </div>
      ))}
      <p className="text-xs text-muted-foreground">
        Estimates only. Comparing a profile does not select a worker. Actual placement and tool arguments can change access.
      </p>
    </section>
  );
}
