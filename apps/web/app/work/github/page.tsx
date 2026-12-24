"use client";

import Link from "next/link";
import { useEffect, useRef, useState } from "react";
import { agentDefinitionSchema } from "@orbit/contracts";
import { errorMessage } from "@orbit/api-client";
import { api } from "@/lib/api";
import { randomId } from "@/lib/browser";
import { toAgentDefinitionBody } from "@/lib/agent-body";
import { issueReader, requestKeyFor, type RequestKey } from "@/lib/issue-reader";
import { findCurrentAgents, unwrap, useAllAgents, useConnections, useExecution, useWorkers, useMe } from "@/lib/queries";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { LoadError } from "@/components/ui/load-error";
import { errorStatus } from "@/lib/http";
import { Select } from "@/components/ui/select";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { PageHeader } from "@/components/ui/page-header";
import { hasPermission } from "@/lib/access";
import { cannotSentence, whoCan } from "@/lib/role-can";
import { plural } from "@/lib/utils";

export default function GithubGuide() {
  const me = useMe();
  const connections = useConnections();
  // An archived reader cannot run, so the guide makes a new one.
  const agents = useAllAgents({ status: "current" });
  const workers = useWorkers();
  const [target, setTarget] = useState("");
  const [selected, setSelected] = useState("");
  const [run, setRun] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  // The key of a start whose answer was lost: trying again finds that run instead of a second one.
  const request = useRef<RequestKey | null>(null);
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
    connections.data?.filter((c) => c.connectorSlug === "github" && c.canUse && ["active", "error"].includes(c.status)) ??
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
  const reader = issueReader(agents.data?.items, "githubIssueReader", connection?.id);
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
  const mayConnect = hasPermission(me.data?.permissions, "connections:write");
  const mayManageWorkers = hasPermission(me.data?.permissions, "settings:write");
  const role = me.data?.user.role;
  // A list that did not load. Only a refusal (403) is about the role; anything else is
  // a load error with Try again, for an Owner as for anyone.
  const failedLists = [connections, workers, agents].filter((list) => list.isError);
  const refused = failedLists.some((list) => errorStatus(list.error) === 403);
  const loadFailure =
    failedLists.length && !refused
      ? {
          error: failedLists[0].error,
          isFetching: failedLists.some((list) => list.isFetching),
          refetch: () => failedLists.forEach((list) => void list.refetch()),
        }
      : null;
  // Each step names who can do it. Someone who can is sent to the page, not to a colleague.
  const problem: { text: string; link?: { href: string; label: string } } | null =
    failedLists.length
      ? {
          text: refused
            ? `Your role cannot see the agents, connections or workers this page needs. Ask ${whoCan("members:write")} for a role that can.`
            : "Agents, connections or workers could not be loaded.",
        }
      : !mayRun
        ? { text: cannotSentence(role, "executions:create", "start executions") }
        : !options.length
          ? mayConnect
            ? {
                text: "No GitHub connection is available to you. Add one that can read issues.",
                link: { href: "/connections/new", label: "Add a connection" },
              }
            : {
                text: `No GitHub connection is shared with you. Ask ${whoCan("connections:write")} to add one that can read issues, or to share theirs with you.`,
              }
          : !online
            ? mayManageWorkers
              ? {
                  text: "No worker with the mock harness is running. Start one. This page checks again automatically.",
                  link: { href: "/workers", label: "Workers" },
                }
              : {
                  text: `No worker with the mock harness is running. Ask ${whoCan("settings:write")} to start one. This page checks again automatically.`,
                }
            : !reader && !mayCreate
              ? { text: cannotSentence(role, "agents:write", "create the issue reader for this connection") }
              : null;

  async function read() {
    if (!connection || !match || !valid || !scoped || busy || active || problem) return;
    setBusy(true);
    setError("");
    setRun("");
    try {
      const name = "Issue reader " + connection.id.slice(-8);
      // Asked again before one is made: the list may be old, or stop before the last agent.
      let id = (reader ?? issueReader(await findCurrentAgents(name), "githubIssueReader", connection.id))?.id;
      if (!id) {
        const definition = agentDefinitionSchema.parse({
          apiVersion: "orbit.io/v1",
          kind: "Agent",
          metadata: {
            name,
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
          mayManageWorkers
            ? "This reader is not set up for a read-only check. Reading issues must be allowed without approval, and pushes and pull requests must be off. Check the connection, the reader agent and your tool policies."
            : `This reader is not set up for a read-only check. Reading issues must be allowed without approval, and pushes and pull requests must be off. Ask ${whoCan("settings:write")} to check the connection, the reader agent and the tool policies.`,
        );
        return;
      }
      request.current = requestKeyFor(request.current, JSON.stringify([id, target.trim()]), randomId);
      const response = unwrap(
        await api.POST("/api/v1/agents/{agent_id}/executions", {
          params: { path: { agent_id: id } },
          body: {
            task: "Read one GitHub issue",
            harness: "mock",
            idempotencyKey: request.current.key,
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
      request.current = null;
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
    <div className="space-y-5 pb-12">
      <PageHeader
        title="Read a GitHub issue"
        back={{ href: "/work", label: "Start work" }}
        description="Check an issue’s title, status and comment count. A mock worker makes a real GitHub request. No model or provider access is needed."
      />
      <div className="space-y-4 rounded-xl border p-4 sm:p-6">
        <Field label="GitHub issue URL">
          <Input
            type="url"
            placeholder="For example: https://github.com/owner/repo/issues/42"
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
        {loadFailure ? (
          <LoadError title="Agents, connections or workers could not be loaded" query={loadFailure} />
        ) : null}
        {ready && !connections.isPending && !agents.isPending && !workers.isPending && problem && !loadFailure && (
          <Callout tone="warning" title="Setup needed">
            {problem.text}
            {problem.link ? (
              <>
                {" "}
                <Link className="underline" href={problem.link.href}>
                  {problem.link.label}
                </Link>
              </>
            ) : null}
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
                {result.state} · {plural(result.comments, "comment")}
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
