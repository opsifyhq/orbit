"use client";

import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus, Trash2 } from "lucide-react";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { Field } from "@/components/ui/field";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";
import { request } from "@/lib/http";
import { errorMessage } from "@orbit/api-client";
import { formatDateTime, relativeTime } from "@/lib/utils";

type MemoryKind = "preference" | "fact" | "state" | "summary" | "short_term";

type MemoryEntry = {
  id: string;
  kind: MemoryKind;
  content: string;
  metadata: Record<string, unknown>;
  createdAt: string;
  expiresAt: string | null;
};

type MemoryConfig = {
  enabled: boolean;
  strategy: "none" | "short_term" | "summary";
  retentionDays: number | null;
  maxEntries: number;
  maxContextBytes: number;
};

type MemoryPage = { items: MemoryEntry[]; config: MemoryConfig };

const KIND_LABELS: Record<MemoryKind, string> = {
  preference: "Preference",
  fact: "Fact",
  state: "State",
  summary: "Run summary",
  short_term: "Recent episode",
};

const KIND_VARIANT: Record<MemoryKind, "success" | "info" | "warning" | "secondary" | "outline"> = {
  preference: "info",
  fact: "success",
  state: "warning",
  summary: "secondary",
  short_term: "outline",
};

const MANUAL_KINDS: MemoryKind[] = ["preference", "fact", "state", "summary", "short_term"];

/** Durable memory for one agent: inspect, curate, edit, delete and clear. */
export function AgentMemoryTab({ agentId, canManage }: { agentId: string; canManage?: boolean }) {
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  // Reading memory is open to anyone who can see the agent. Changing it needs a role
  // that can edit agents.
  const canWrite = useCan("agents:write", canManage);
  const queryKey = ["agent-memory", agentId] as const;
  const memory = useQuery({
    queryKey,
    queryFn: () => request<MemoryPage>(`/api/v1/agents/${agentId}/memory?limit=200`),
  });
  const [kind, setKind] = useState<MemoryKind>("preference");
  const [content, setContent] = useState("");
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editKind, setEditKind] = useState<MemoryKind>("fact");
  const [editContent, setEditContent] = useState("");

  const refresh = () => void queryClient.invalidateQueries({ queryKey });
  const create = useMutation({
    mutationFn: (body: { kind: MemoryKind; content: string }) =>
      request<MemoryEntry>(`/api/v1/agents/${agentId}/memory`, {
        method: "POST",
        body: JSON.stringify(body),
      }),
    onSuccess: () => {
      setContent("");
      refresh();
      toast.success("Memory added");
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  const update = useMutation({
    mutationFn: (body: { id: string; kind: MemoryKind; content: string }) =>
      request<MemoryEntry>(`/api/v1/agents/${agentId}/memory/${body.id}`, {
        method: "PATCH",
        body: JSON.stringify({ kind: body.kind, content: body.content }),
      }),
    onSuccess: () => {
      setEditingId(null);
      refresh();
      toast.success("Memory updated");
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  const remove = useMutation({
    mutationFn: (id: string) =>
      request<void>(`/api/v1/agents/${agentId}/memory/${id}`, { method: "DELETE" }),
    onSuccess: () => {
      refresh();
      toast.success("Memory deleted");
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  const clear = useMutation({
    mutationFn: () =>
      request<{ deleted: number }>(`/api/v1/agents/${agentId}/memory`, { method: "DELETE" }),
    onSuccess: (result) => {
      refresh();
      toast.success(`Cleared ${result.deleted} memory ${result.deleted === 1 ? "entry" : "entries"}`);
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  if (memory.isLoading) return <Skeleton className="h-64 rounded-xl" />;
  if (memory.isError || !memory.data) {
    return (
      <Callout
        tone="danger"
        title="Memory could not be loaded"
        action={
          <Button size="sm" variant="outline" onClick={() => void memory.refetch()}>
            Try again
          </Button>
        }
      >
        {memory.isError ? errorMessage(memory.error) : "No memory response."}
      </Callout>
    );
  }
  const { items, config } = memory.data;
  return (
    <div className="space-y-5">
      {!config.enabled ? (
        <Callout tone="warning" title="Memory is off for this agent">
          Stored entries are kept, but they are not retrieved into runs until memory is enabled
          in Agent Studio under Autonomy and limits → Memory.
        </Callout>
      ) : null}

      <Card>
        <CardHeader>
          <CardTitle as="h2">How memory is used</CardTitle>
        </CardHeader>
        <CardContent className="space-y-2 text-[13px] text-muted-foreground">
          <p>
            Retrieval: up to <span className="font-medium text-foreground">{config.maxEntries}</span>{" "}
            entries, at most{" "}
            <span className="font-medium text-foreground">{config.maxContextBytes.toLocaleString("en")}</span>{" "}
            bytes, ranked by relevance to the task and recency. Preferences, facts and state are
            prioritised.
          </p>
          <p>
            Strategy <span className="font-medium text-foreground">{config.strategy}</span>
            {config.retentionDays
              ? ` · retained ${config.retentionDays} ${config.retentionDays === 1 ? "day" : "days"}`
              : " · no automatic expiry"}
            . Successful runs store a compact summary of the task and outcome.
          </p>
        </CardContent>
      </Card>

      {!canWrite.allowed ? (
        canWrite.loading ? null : (
          <p className="text-[13px] text-muted-foreground">{canWrite.reason("add, edit or clear memory")}</p>
        )
      ) : (
      <Card>
        <CardHeader className="flex-row items-center justify-between gap-3">
          <CardTitle as="h2">Add memory</CardTitle>
          {items.length ? (
            <Button
              type="button"
              variant="outline"
              size="sm"
              loading={clear.isPending}
              onClick={async () => {
                if (
                  await confirm({
                    title: "Clear all memory?",
                    // The list shows at most one page; the server deletes every entry.
                    description: "Delete every memory entry of this agent. This cannot be undone.",
                    confirmLabel: "Clear memory",
                    destructive: true,
                  })
                ) {
                  clear.mutate();
                }
              }}
            >
              Clear all
            </Button>
          ) : null}
        </CardHeader>
        <CardContent className="space-y-4">
          <div className="grid gap-4 sm:grid-cols-[12rem_minmax(0,1fr)]">
            <Field label="Kind" htmlFor="memory-kind">
              <Select
                id="memory-kind"
                value={kind}
                onChange={(event) => setKind(event.target.value as MemoryKind)}
              >
                {MANUAL_KINDS.map((value) => (
                  <option key={value} value={value}>
                    {KIND_LABELS[value]}
                  </option>
                ))}
              </Select>
            </Field>
            <Field
              label="Content"
              htmlFor="memory-content"
              hint="Facts the agent should remember, a preference, current state, or a hand-written summary."
            >
              <Textarea
                id="memory-content"
                className="min-h-[96px]"
                value={content}
                onChange={(event) => setContent(event.target.value)}
                placeholder="For example: Always report amounts in EUR. The staging cluster runs in eu-west-1."
              />
            </Field>
          </div>
          <Button
            type="button"
            loading={create.isPending}
            disabled={!content.trim()}
            onClick={() => create.mutate({ kind, content: content.trim() })}
          >
            <Plus /> Add memory
          </Button>
        </CardContent>
      </Card>
      )}

      <Card>
        <CardHeader>
          <CardTitle as="h2">Stored memory</CardTitle>
        </CardHeader>
        <CardContent>
          {items.length === 0 ? (
            <p className="text-[13px] text-muted-foreground">
              No memory yet. Add a preference or fact above; successful runs will add compact
              summaries once memory is enabled.
            </p>
          ) : (
            <ul className="divide-y">
              {items.map((entry) => {
                const editing = editingId === entry.id;
                return (
                  <li key={entry.id} className="space-y-2 py-3 first:pt-0 last:pb-0">
                    {editing ? (
                      <div className="space-y-3">
                        <div className="grid gap-3 sm:grid-cols-[12rem_minmax(0,1fr)]">
                          <Select
                            aria-label="Memory kind"
                            value={editKind}
                            onChange={(event) => setEditKind(event.target.value as MemoryKind)}
                          >
                            {MANUAL_KINDS.map((value) => (
                              <option key={value} value={value}>
                                {KIND_LABELS[value]}
                              </option>
                            ))}
                          </Select>
                          <Textarea
                            aria-label="Memory content"
                            className="min-h-[84px]"
                            value={editContent}
                            onChange={(event) => setEditContent(event.target.value)}
                          />
                        </div>
                        <div className="flex flex-wrap gap-2">
                          <Button
                            type="button"
                            size="sm"
                            loading={update.isPending}
                            disabled={!editContent.trim()}
                            onClick={() =>
                              update.mutate({
                                id: entry.id,
                                kind: editKind,
                                content: editContent.trim(),
                              })
                            }
                          >
                            Save
                          </Button>
                          <Button
                            type="button"
                            size="sm"
                            variant="outline"
                            onClick={() => setEditingId(null)}
                          >
                            Cancel
                          </Button>
                        </div>
                      </div>
                    ) : (
                      <>
                        <div className="flex flex-wrap items-center gap-2">
                          <Badge variant={KIND_VARIANT[entry.kind]}>{KIND_LABELS[entry.kind]}</Badge>
                          <span className="text-xs text-muted-foreground">
                            Added {relativeTime(entry.createdAt)}
                            {entry.expiresAt ? ` · expires ${formatDateTime(entry.expiresAt)}` : ""}
                            {typeof entry.metadata.task === "string" && entry.metadata.task
                              ? ` · task: ${entry.metadata.task}`
                              : ""}
                          </span>
                          {canWrite.allowed ? (
                          <span className="ml-auto flex gap-1">
                            <Button
                              type="button"
                              size="sm"
                              variant="ghost"
                              onClick={() => {
                                setEditingId(entry.id);
                                setEditKind(entry.kind);
                                setEditContent(entry.content);
                              }}
                            >
                              Edit
                            </Button>
                            <Button
                              type="button"
                              size="icon-sm"
                              variant="ghost"
                              aria-label="Delete memory entry"
                              loading={remove.isPending && remove.variables === entry.id}
                              onClick={async () => {
                                if (
                                  await confirm({
                                    title: "Delete memory entry?",
                                    description: "The agent will no longer retrieve this memory. This cannot be undone.",
                                    confirmLabel: "Delete",
                                    destructive: true,
                                  })
                                ) {
                                  remove.mutate(entry.id);
                                }
                              }}
                            >
                              <Trash2 />
                            </Button>
                          </span>
                          ) : null}
                        </div>
                        <p className="max-h-64 overflow-auto whitespace-pre-wrap break-words text-[13px]">
                          {entry.content}
                        </p>
                      </>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </CardContent>
      </Card>
    </div>
  );
}
