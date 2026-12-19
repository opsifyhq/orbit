"use client";

import Link from "next/link";
import { useEffect, useState } from "react";
import { agentDefinitionSchema } from "@orbit/contracts";
import { errorMessage } from "@orbit/api-client";
import { api } from "@/lib/api";
import { randomId } from "@/lib/browser";
import { toAgentDefinitionBody } from "@/lib/agent-body";
import { gitlabProjectInScope, gitlabWebRoot, parseGitlabIssueTarget } from "@/lib/gitlab-issue-link";
import { unwrap, useAllAgents, useConnections, useExecution, useWorkers, useMe } from "@/lib/queries";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Select } from "@/components/ui/select";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { PageHeader } from "@/components/ui/page-header";
import { hasPermission } from "@/lib/access";

/**
 * Read one GitLab issue through a connection, as the GitHub guide does for GitHub:
 * an Observe agent bound to the connection with `issues.get` only, a mock worker,
 * one request to the connection's own instance. Nothing is written.
 */
export default function GitlabGuide() {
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
  const key = me.data && "gitlab-issue-guide-" + me.data.organization.id + "-" + me.data.user.id;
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
    connections.data?.filter((c) => c.connectorSlug === "gitlab" && ["active", "error"].includes(c.status)) ??
    [];
  const connection =
    options.find((c) => c.id === selected) ?? (!selected && options.length === 1 ? options[0] : undefined);
  // The link is read against the instance the connection points at, never another.
  // A connection that names no instance reads nothing.
  const root = connection ? gitlabWebRoot(connection.config) : null;
  const issue = root ? parseGitlabIssueTarget(target, root) : null;
  const scoped = !!issue && gitlabProjectInScope(connection?.config, issue.project);
  const online = workers.data?.some((w) => w.live && w.harnesses.includes("mock"));
  const reader = agents.data?.items.find(
    (a) => connection && (a.labels as Record<string, string>)?.gitlabIssueReader === connection.id,
  );
  const mayCreate = hasPermission(me.data?.permissions, "agents:write");
  const mayRun = hasPermission(me.data?.permissions, "executions:create");
  const execution = useExecution(run || undefined);
  const result = (
    execution.data?.output as {
      gitlabIssue?: { title: string; project: string; number: number; state?: string | null; url?: string | null };
    }
  )?.gitlabIssue;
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
          ? "Ask an administrator to share a GitLab connection with read access to issues."
          : !online
            ? "Ask an administrator to start a mock worker. This page checks again automatically."
            : !reader && !mayCreate
              ? "Ask an administrator to create the issue reader for this connection."
              : null;

  async function read() {
    if (!connection || !issue || !scoped || busy || active || problem) return;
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
            name: "GitLab issue reader " + connection.id.slice(-8),
            labels: { gitlabIssueReader: connection.id },
          },
          spec: {
            instructions: { system: "Return the requested issue facts." },
            autonomy: { level: 1 },
            connectors: [{ connector: "gitlab", connectionId: connection.id, capabilities: ["issues.get"] }],
          },
        });
        id = unwrap(await api.POST("/api/v1/agents", { body: toAgentDefinitionBody(definition) })).id;
        await agents.refetch();
      }
      const [access] = unwrap(
        await api.POST("/api/v1/github-preview", { body: { agentId: id, codeHost: "gitlab" } }),
      );
      if (access?.readIssue !== "allow" || access.push !== "deny" || access.createPr !== "deny") {
        setError(
          "Ask an administrator to check the reader’s access. This task requires issues.get without approval and denies pushes and merge requests.",
        );
        return;
      }
      const response = unwrap(
        await api.POST("/api/v1/agents/{agent_id}/executions", {
          params: { path: { agent_id: id } },
          body: {
            task: "Read one GitLab issue",
            harness: "mock",
            idempotencyKey: randomId(),
            payload: {
              gitlabIssueLookup: {
                connectionId: connection.id,
                project: issue.project,
                number: issue.number,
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
        title="Read a GitLab issue"
        back={{ href: "/work", label: "Start work" }}
        description="Check an issue’s title and status on your GitLab instance. A mock worker makes one real request to the instance the connection points at. No model or provider access is needed."
      />
      <div className="space-y-4 rounded-xl border p-4 sm:p-6">
        <Field label="GitLab connection">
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
        {connection && root && <p className="break-all text-[13px] text-muted-foreground">Instance: {root}</p>}
        {connection && !root && (
          <p role="alert" className="break-words text-sm">
            This connection names no GitLab instance, so nothing is read. Set the API URL of your instance
            (baseUrl) on the connection.
          </p>
        )}
        <Field label="GitLab issue URL or reference">
          <Input
            type="text"
            inputMode="url"
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
            placeholder={(root || "https://gitlab.example.com") + "/group/project/-/issues/42"}
            value={target}
            disabled={!ready || busy || !!active || (!!connection && !root)}
            onChange={(e) => {
              edit();
              setTarget(e.target.value);
            }}
          />
        </Field>
        {target && root && !issue && (
          <p role="alert" className="break-words text-sm">
            Paste an issue link from {root}, such as {root}/group/project/-/issues/42. If you reach GitLab at
            another address, enter the issue as group/project#42.
          </p>
        )}
        {issue && scoped && (
          <p className="break-all text-sm font-medium">
            Read only · {issue.project} #{issue.number}
          </p>
        )}
        {issue && !scoped && (
          <p role="alert" className="break-words text-sm">
            This connection excludes {issue.project}. Choose another connection.
          </p>
        )}
        <p className="text-sm text-muted-foreground">
          {reader
            ? "Using your saved Observe reader."
            : "This creates an Observe reader for this connection."}{" "}
          Only issue reads are requested. Pushes, comments and merge requests are disabled. The worker checks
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
          disabled={!ready || !!problem || !connection || !issue || !scoped || !agents.data || !!active}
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
              {result.state ? <p>{result.state}</p> : null}
              {result.url && /^https?:\/\//i.test(result.url) ? (
                <a href={result.url} target="_blank" rel="noreferrer" className="break-all underline">
                  {result.project} #{result.number}
                </a>
              ) : (
                <p>
                  {result.project} #{result.number}
                </p>
              )}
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
