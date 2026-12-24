"use client";

import Link from "next/link";
import { useEffect, useRef, useState } from "react";
import { agentDefinitionSchema } from "@orbit/contracts";
import { errorMessage } from "@orbit/api-client";
import { api } from "@/lib/api";
import { randomId } from "@/lib/browser";
import { toAgentDefinitionBody } from "@/lib/agent-body";
import { gitlabProjectInScope, gitlabWebRoot, parseGitlabIssueTarget } from "@/lib/gitlab-issue-link";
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

/**
 * Read one GitLab issue through a connection, as the GitHub guide does for GitHub:
 * an Observe agent bound to the connection with `issues.get` only, a mock worker,
 * one request to the connection's own instance. Nothing is written.
 */
export default function GitlabGuide() {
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
    connections.data?.filter((c) => c.connectorSlug === "gitlab" && c.canUse && ["active", "error"].includes(c.status)) ??
    [];
  const connection =
    options.find((c) => c.id === selected) ?? (!selected && options.length === 1 ? options[0] : undefined);
  // The link is read against the instance the connection points at, never another.
  // A connection that names no instance reads nothing.
  const root = connection ? gitlabWebRoot(connection.config) : null;
  const issue = root ? parseGitlabIssueTarget(target, root) : null;
  const scoped = !!issue && gitlabProjectInScope(connection?.config, issue.project);
  const online = workers.data?.some((w) => w.live && w.harnesses.includes("mock"));
  const reader = issueReader(agents.data?.items, "gitlabIssueReader", connection?.id);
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
                text: "No GitLab connection is available to you. Add one that can read issues.",
                link: { href: "/connections/new", label: "Add a connection" },
              }
            : {
                text: `No GitLab connection is shared with you. Ask ${whoCan("connections:write")} to add one that can read issues, or to share theirs with you.`,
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
    if (!connection || !issue || !scoped || busy || active || problem) return;
    setBusy(true);
    setError("");
    setRun("");
    try {
      const name = "GitLab issue reader " + connection.id.slice(-8);
      // Asked again before one is made: the list may be old, or stop before the last agent.
      let id = (reader ?? issueReader(await findCurrentAgents(name), "gitlabIssueReader", connection.id))?.id;
      if (!id) {
        const definition = agentDefinitionSchema.parse({
          apiVersion: "orbit.io/v1",
          kind: "Agent",
          metadata: {
            name,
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
          mayManageWorkers
            ? "This reader is not set up for a read-only check. Reading issues must be allowed without approval, and pushes and merge requests must be off. Check the connection, the reader agent and your tool policies."
            : `This reader is not set up for a read-only check. Reading issues must be allowed without approval, and pushes and merge requests must be off. Ask ${whoCan("settings:write")} to check the connection, the reader agent and the tool policies.`,
        );
        return;
      }
      request.current = requestKeyFor(request.current, JSON.stringify([id, target.trim()]), randomId);
      const response = unwrap(
        await api.POST("/api/v1/agents/{agent_id}/executions", {
          params: { path: { agent_id: id } },
          body: {
            task: "Read one GitLab issue",
            harness: "mock",
            idempotencyKey: request.current.key,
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
