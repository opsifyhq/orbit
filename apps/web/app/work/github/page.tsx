"use client";

import Link from "next/link";
import { useEffect, useState } from "react";
import { agentDefinitionSchema } from "@orbit/contracts";
import { errorMessage } from "@orbit/api-client";
import { api } from "@/lib/api";
import { randomId } from "@/lib/browser";
import { toAgentDefinitionBody } from "@/lib/agent-body";
import { unwrap, useAllAgents, useConnections, useExecution, useWorkers, useMe } from "@/lib/queries";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Select } from "@/components/ui/select";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { PageHeader } from "@/components/ui/page-header";
import { hasPermission } from "@/lib/access";

export default function GithubGuide() {
  const me = useMe();
  const connections = useConnections();
  const agents = useAllAgents();
  const workers = useWorkers();
  const [target, setTarget] = useState("");
  const [selected, setSelected] = useState("");
  const [run, setRun] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [restored, setRestored] = useState("");
  const key = me.data && "issue-guide-" + me.data.organization.id + "-" + me.data.user.id;
  const ready = !!key && restored === key;
  useEffect(() => {
    if (!key) return;
    try {
      const draft = JSON.parse(sessionStorage.getItem(key) ?? "{}");
      setTarget(draft.target ?? "");
      setSelected(draft.selected ?? "");
      setRun(draft.run ?? "");
    } catch {
      /* Storage is optional. */
    }
    setRestored(key);
  }, [key]);
  useEffect(() => {
    if (ready && key)
      try {
        sessionStorage.setItem(key, JSON.stringify({ target, selected, run }));
      } catch {
        /* Still works in memory. */
      }
  }, [key, ready, target, selected, run]);

  const options =
    connections.data?.filter((c) => c.connectorSlug === "github" && ["active", "error"].includes(c.status)) ??
    [];
  const connection =
    options.find((c) => c.id === selected) ?? (!selected && options.length === 1 ? options[0] : undefined);
  const scope = (connection?.config as { allowedRepositories?: unknown })?.allowedRepositories;
  const repositories = Array.isArray(scope)
    ? scope.filter((r): r is string => typeof r === "string" && !!r.trim())
    : [];
  const match = /^https:\/\/github\.com\/([\w-]+)\/([\w.-]+)\/issues\/([1-9]\d{0,9})\/?$/.exec(target.trim());
  const repo = match && match[1] + "/" + match[2];
  const valid =
    match &&
    Number(match[3]) <= 4294967295 &&
    match[1].length <= 100 &&
    match[2].length <= 100 &&
    ![".", ".."].includes(match[2]);
  const scoped =
    repo && (!repositories.length || repositories.some((r) => r.trim().toLowerCase() === repo.toLowerCase()));
  const online = workers.data?.some((w) => w.live && w.harnesses.includes("mock"));
  const reader = agents.data?.items.find(
    (a) => connection && (a.labels as Record<string, string>)?.githubIssueReader === connection.id,
  );
  const mayCreate = hasPermission(me.data?.permissions, "agents:write");
  const mayRun = hasPermission(me.data?.permissions, "executions:create");
  const execution = useExecution(run || undefined);
  const result = (
    execution.data?.output as {
      githubIssue?: { title: string; repository: string; number: number; state: string; comments: number };
    }
  )?.githubIssue;
  const active =
    run &&
    (!execution.data ||
      ["queued", "dispatched", "running", "awaiting_approval"].includes(execution.data.status)) &&
    !execution.isError;
  const problem =
    connections.isError || workers.isError || agents.isError
      ? "Ask an administrator for access to agents, connections and workers."
      : !mayRun
        ? "Ask an administrator for permission to start executions."
        : !options.length
          ? "Ask an administrator to share a GitHub connection with read access to issues."
          : !online
            ? "Ask an administrator to start a mock worker. This page checks again automatically."
            : !reader && !mayCreate
              ? "Ask an administrator to create the issue reader for this connection."
              : null;

  async function read() {
    if (!connection || !match || !valid || !scoped || busy || active || problem) return;
    setBusy(true);
    setError("");
    setRun("");
    try {
      let id = reader?.id;
      if (!id) {
        const definition = agentDefinitionSchema.parse({
          apiVersion: "orbit.io/v1",
          kind: "Agent",
          metadata: {
            name: "Issue reader " + connection.id.slice(-8),
            labels: { githubIssueReader: connection.id },
          },
          spec: {
            instructions: { system: "Return the requested issue facts." },
            autonomy: { level: 1 },
            connectors: [{ connector: "github", connectionId: connection.id, capabilities: ["issues.get"] }],
          },
        });
        id = unwrap(await api.POST("/api/v1/agents", { body: toAgentDefinitionBody(definition) })).id;
        await agents.refetch();
      }
      const [access] = unwrap(await api.POST("/api/v1/github-preview", { body: { agentId: id } }));
      if (access?.readIssue !== "allow" || access.push !== "deny" || access.createPr !== "deny") {
        setError(
          "Ask an administrator to check the reader’s access. This task requires issues.get without approval and denies pushes and PRs.",
        );
        return;
      }
      const response = unwrap(
        await api.POST("/api/v1/agents/{agent_id}/executions", {
          params: { path: { agent_id: id } },
          body: {
            task: "Read one GitHub issue",
            harness: "mock",
            idempotencyKey: randomId(),
            payload: {
              githubIssueLookup: {
                connectionId: connection.id,
                owner: match[1],
                repo: match[2],
                number: Number(match[3]),
              },
            },
          },
        }),
      );
      setRun(response.id);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  }
  function edit() {
    setError("");
    setRun("");
  }
  return (
    <div className="mx-auto max-w-2xl space-y-5 pb-12">
      <PageHeader
        title="Read a GitHub issue"
        back={{ href: "/work", label: "Start work" }}
        description="Check an issue’s title, status and comment count. A mock worker makes a real GitHub request. No model or provider access is needed."
      />
      <div className="space-y-4 rounded-xl border p-4 sm:p-6">
        <Field label="GitHub issue URL">
          <Input
            type="url"
            placeholder="https://github.com/owner/repo/issues/42"
            value={target}
            disabled={!ready || busy || !!active}
            onChange={(e) => {
              edit();
              setTarget(e.target.value);
            }}
          />
        </Field>
        {target && !valid && <p role="alert">Paste a github.com issue link with a positive issue number.</p>}
        <Field label="GitHub connection">
          <Select
            value={connection?.id ?? ""}
            disabled={!ready || busy || !!active}
            onChange={(e) => {
              edit();
              setSelected(e.target.value);
            }}
          >
            <option value="">Choose a connection</option>
            {options.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </Select>
        </Field>
        {valid && match && scoped && (
          <p className="break-all text-sm font-medium">Read only · {repo} #{match[3]}</p>
        )}
        {connection && valid && !scoped && (
          <p role="alert">This connection excludes {repo}. Choose another connection.</p>
        )}
        <p className="text-sm text-muted-foreground">
          {reader
            ? "Using your saved Observe reader."
            : "This creates an Observe reader for this connection."}{" "}
          Only issue reads are requested. Pushes, comments and pull requests are disabled. The worker checks
          policy before reading. The result is saved in run history.
        </p>
        {ready && !connections.isPending && !agents.isPending && !workers.isPending && problem && (
          <Callout tone="warning" title="Setup needed">
            {problem}{" "}
            <Link className="underline" href="/connections">
              Connections
            </Link>{" "}
            ·{" "}
            <Link className="underline" href="/workers">
              Workers
            </Link>
          </Callout>
        )}
        {error && (
          <Callout tone="warning" title="Could not start">
            {error}
          </Callout>
        )}
        <Button
          className="w-full sm:w-auto"
          disabled={!ready || !!problem || !connection || !valid || !scoped || !agents.data || !!active}
          loading={busy}
          onClick={() => void read()}
        >
          {reader ? "Read issue" : "Create reader and read issue"}
        </Button>
      </div>
      {run && (
        <section aria-live="polite" className="space-y-2 break-words rounded-xl border p-4 sm:p-6">
          {result ? (
            <>
              <h2 className="font-semibold">{result.title}</h2>
              <p>
                {result.state} · {result.comments} comments
              </p>
              <a
                href={"https://github.com/" + result.repository + "/issues/" + result.number}
                target="_blank"
                rel="noreferrer"
                className="underline"
              >
                {result.repository} #{result.number}
              </a>
            </>
          ) : active ? (
            <p>Waiting for the worker…</p>
          ) : (
            <p>
              Issue unavailable. Check the URL, connection access, worker version and tool policy in the run
              history.
            </p>
          )}
          <Link className="block underline" href={"/executions/" + run}>
            View run history
          </Link>
        </section>
      )}
    </div>
  );
}
