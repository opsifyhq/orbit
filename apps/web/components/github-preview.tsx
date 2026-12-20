"use client";

import { useEffect, useState } from "react";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { unwrap, useWorkerProfiles } from "@/lib/queries";
import { Callout } from "@/components/ui/callout";
import { Disclosure } from "@/components/ui/disclosure";
import { Select } from "@/components/ui/select";
import { githubRows, githubSummary } from "@/lib/run-view";

const decisions = { allow: "Allowed", deny: "Denied", require_approval: "Approval required" };

/**
 * What a run may do on GitHub, for the agents that have a GitHub connection. An agent
 * without one has nothing to show here, so the box is left out (general work first), and
 * it starts collapsed: the summary line carries what matters before starting.
 */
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
    // Comparing another worker setup keeps the box in place while the answer loads.
    placeholderData: keepPreviousData,
  });
  const rows = githubRows(preview.data);
  // Once an agent turned out to have a GitHub connection the box stays, also when
  // comparing another worker setup fails: the reason is then shown inside it.
  const [shown, setShown] = useState(false);
  useEffect(() => {
    if (rows.length) setShown(true);
  }, [rows.length]);
  // Nothing to say until an agent turns out to have a GitHub connection.
  if (!rows.length && !shown) return null;
  return (
    <Disclosure title="GitHub permissions" summary={preview.isError ? "Could not be checked" : githubSummary(rows)} className="min-w-0 text-sm">
      <div className="min-w-0 space-y-3 break-words">
        {profiles.data?.length ? (
          <label className="block space-y-1">
            <span>Compare worker setups</span>
            <Select value={profile} onChange={(event) => setProfile(event.target.value)} className="w-full min-w-0">
              <option value="">Run defaults</option>
              {profiles.data.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
            </Select>
          </label>
        ) : null}
        {preview.isFetching ? <p role="status">Checking permissions…</p> : null}
        {preview.isError ? (
          <Callout tone="warning" title="Permissions unavailable">
            Check access to the agent, connections and worker setup before starting.
          </Callout>
        ) : rows.map((row, index) => (
          <div key={index} className="space-y-2 [overflow-wrap:anywhere]">
            <p className="font-medium">{row.agent} · {row.profile ?? "Worker unknown"}</p>
            <p>{!row.bound ? "No GitHub tools through ORBIT" : row.repositories.length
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
                Direct credentials can bypass broker restrictions, approvals and audit. Disable GitHub CLI credentials on the worker setup before starting.
              </Callout>
            )}
          </div>
        ))}
        <p className="text-xs text-muted-foreground">
          Estimates only. Comparing a setup does not select a worker. Actual placement and tool arguments can change access.
        </p>
      </div>
    </Disclosure>
  );
}
