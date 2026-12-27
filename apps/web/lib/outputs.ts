"use client";

import type { components } from "@orbit/api-client";

import { request, requestAll } from "./http.ts";
import { outputAgentIds } from "./output-meta.ts";

export type OutputKind = "slack" | "mattermost" | "webhook" | "telegram" | "s3" | "smtp";

/** The schema has `kind` as text and `config` as unknown JSON; the forms need them narrower. */
export type OutputView = Omit<components["schemas"]["OutputView"], "kind" | "config"> & {
  kind: OutputKind;
  config?: Record<string, unknown>;
};

/** One delivery of an output. Run fields are null when the caller may not see the run. */
export type OutputDelivery = components["schemas"]["OutputDeliveryView"];

export interface OutputInput {
  name: string;
  kind: OutputKind;
  agentId?: string | null;
  agentIds?: string[];
  teamId?: string | null;
  events: string[];
  webhookUrl?: string;
  /** Telegram bot token, write-only. Omit when editing to keep the stored token. */
  botToken?: string;
  /** Numeric Telegram user/group/channel id (for example -100…). */
  chatId?: string | null;
  /** Optional numeric Telegram forum topic id. */
  messageThreadId?: string | null;
  /** S3 credential JSON: accessKeyId/secretAccessKey/sessionToken. Write-only. */
  s3Credential?: string;
  /** SMTP credential JSON: username/password. Write-only. */
  smtpCredential?: string;
  /** Non-secret S3 settings. */
  config?: Record<string, unknown>;
  template?: string | null;
  enabled: boolean;
}

export function listOutputs(): Promise<OutputView[]> {
  return requestAll<OutputView>("/api/v1/outputs");
}

export function listOutputDeliveries(id: string, limit = 25): Promise<OutputDelivery[]> {
  return request<{ items: OutputDelivery[] }>(`/api/v1/outputs/${id}/deliveries?limit=${limit}`).then(
    (page) => page.items,
  );
}

/** Add an existing output to an agent, or assign its single team target. */
export function retargetOutput(
  output: OutputView,
  scope: "agent" | "team",
  id: string,
): OutputInput {
  const base = {
    name: output.name,
    kind: output.kind,
    events: output.events,
    template: output.template ?? null,
    enabled: output.enabled,
    chatId: output.chatId ?? null,
    messageThreadId: output.messageThreadId ?? null,
    config: output.config ?? {},
  };
  if (scope === "agent") {
    return {
      ...base,
      agentIds: [...new Set([...outputAgentIds(output), id])],
      teamId: null,
    };
  }
  return { ...base, agentIds: [], teamId: id };
}

export function createOutput(body: OutputInput): Promise<OutputView> {
  return request<OutputView>("/api/v1/outputs", {
    method: "POST",
    body: JSON.stringify(body),
  });
}

/** Changes what `body` names; the API keeps everything that is left out. */
export function updateOutput(
  id: string,
  body: Partial<OutputInput> & { expectedUpdatedAt?: string },
): Promise<OutputView> {
  return request<OutputView>(`/api/v1/outputs/${id}`, {
    method: "PATCH",
    body: JSON.stringify(body),
  });
}

/** Sends nothing else, so the notification stays for the same agents or team. */
export function setOutputEnabled(id: string, enabled: boolean): Promise<OutputView> {
  return updateOutput(id, { enabled });
}

export function deleteOutput(id: string): Promise<void> {
  return request<void>(`/api/v1/outputs/${id}`, { method: "DELETE" });
}

export function testOutput(id: string): Promise<void> {
  return request<void>(`/api/v1/outputs/${id}/test`, {
    method: "POST",
    body: "{}",
  });
}
