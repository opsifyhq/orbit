import { HARNESS_NAMES } from "./harness-names.ts";
import { mergeProviderConfig } from "./provider-config.ts";

/**
 * Pure helpers for model providers: labels, the form draft and the config it renders,
 * and status. No runtime imports beyond `provider-config`, so `node --test` can load it.
 */

export type ProviderKind = "openai_compatible" | "anthropic" | "harness_managed";

/** The fields of a provider the API returns that these helpers read. */
export interface ProviderLike {
  id: string;
  name: string;
  kind: string;
  enabled: boolean;
  hasCredential: boolean;
  config: unknown;
  /** The stored result of the last connection test, when there is one. */
  lastTest?: StoredTest | null;
}

/** `lastTest` as the API returns it. */
export interface StoredTest {
  at: string;
  ok: boolean;
  latencyMs: number;
  modelCount: number;
  error?: string | null;
}

export const KIND_LABEL: Record<ProviderKind, string> = {
  openai_compatible: "OpenAI-compatible",
  anthropic: "Anthropic",
  harness_managed: "Harness-managed",
};

export const kindLabel = (kind: string) => KIND_LABEL[kind as ProviderKind] ?? kind;

/**
 * A provider ORBIT talks to itself. Every kind except `harness_managed` qualifies,
 * including endpoints and Anthropic providers; do not narrow this to OpenAI-compatible.
 */
export function isOrbitManagedProvider(kind: string): boolean {
  return kind !== "harness_managed";
}

/** The harnesses that can own a provider, in menu order, with their product names. */
export const HARNESS_LABEL: Record<string, string> = Object.fromEntries(
  ["opencode", "claude_code", "pi"].map((slug) => [slug, HARNESS_NAMES[slug]]),
);

export const ANTHROPIC_BASE_URL = "https://api.anthropic.com/v1";

export const PROVIDER_PRESETS = [
  { id: "custom", label: "Custom endpoint", baseUrl: "", hint: "Any OpenAI-compatible /v1 API." },
  {
    id: "openai",
    label: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    hint: "Use an OpenAI API key.",
  },
  {
    id: "openrouter",
    label: "OpenRouter",
    baseUrl: "https://openrouter.ai/api/v1",
    hint: "Use an OpenRouter API key. Model ids are the ones OpenRouter lists.",
  },
  {
    id: "deepseek",
    label: "DeepSeek",
    baseUrl: "https://api.deepseek.com",
    hint: "Use a DeepSeek API key; the OpenAI-compatible endpoint is the root URL.",
  },
  {
    id: "gemini",
    label: "Google Gemini",
    baseUrl: "https://generativelanguage.googleapis.com/v1beta/openai",
    hint: "Gemini's OpenAI-compatible endpoint with a Gemini API key.",
  },
  {
    id: "azure",
    label: "Azure OpenAI",
    baseUrl: "https://YOUR-RESOURCE.openai.azure.com/openai/v1",
    hint: "Replace YOUR-RESOURCE. Azure's v1 API accepts the key as a bearer token.",
  },
] as const;

export type CompatKey = "tools" | "streaming" | "jsonMode" | "vision" | "modelsEndpoint";

export const COMPAT_FLAGS: Array<{ key: CompatKey; title: string; description: string }> = [
  { key: "tools", title: "Tool calling", description: "The endpoint supports function and tool calls." },
  { key: "streaming", title: "Streaming", description: "Responses can be streamed token by token." },
  { key: "jsonMode", title: "JSON mode", description: "The endpoint can force valid JSON output." },
  { key: "vision", title: "Vision", description: "Accepts images as input." },
  { key: "modelsEndpoint", title: "Models endpoint", description: "Lists models at /models." },
];

export interface ProviderDraft {
  name: string;
  kind: ProviderKind;
  baseUrl: string;
  model: string;
  /** The model catalog, one id per entry. */
  models: string[];
  credential: string;
  contextWindow: string;
  maxOutputTokens: string;
  tools: boolean;
  streaming: boolean;
  jsonMode: boolean;
  vision: boolean;
  modelsEndpoint: boolean;
  harnessProvider: string;
  harnessKind: string;
  enabled: boolean;
}

export const EMPTY_DRAFT: ProviderDraft = {
  name: "",
  kind: "openai_compatible",
  baseUrl: "",
  model: "",
  models: [],
  credential: "",
  contextWindow: "",
  maxOutputTokens: "",
  tools: false,
  streaming: true,
  jsonMode: false,
  vision: false,
  modelsEndpoint: true,
  harnessProvider: "opencode-go",
  harnessKind: "opencode",
  enabled: true,
};

/** The provider name a harness uses when ORBIT knows a usual one. */
export const HARNESS_PROVIDER_DEFAULT: Record<string, string> = { opencode: "opencode-go" };

const asRecord = (value: unknown): Record<string, unknown> =>
  value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};

/** The model catalog stored under `settings.models` (harness-managed) or fetched earlier. */
export function catalogOf(config: unknown): string[] {
  const models = asRecord(asRecord(config).settings).models;
  return Array.isArray(models) ? models.filter((item): item is string => typeof item === "string") : [];
}

/** "a, b ,, c" → ["a", "b", "c"], without duplicates. */
export function parseModels(value: string): string[] {
  return [...new Set(value.split(/[,\n]/).map((item) => item.trim()).filter(Boolean))];
}

/** A draft for editing a stored provider. The credential is write-only and starts empty. */
export function draftFrom(provider: ProviderLike): ProviderDraft {
  const config = asRecord(provider.config);
  const compat = asRecord(config.compat);
  return {
    ...EMPTY_DRAFT,
    name: provider.name,
    kind: (provider.kind as ProviderKind) ?? "openai_compatible",
    baseUrl: String(config.baseUrl ?? ""),
    model: String(config.model ?? ""),
    models: catalogOf(config),
    contextWindow: config.contextWindow ? String(config.contextWindow) : "",
    maxOutputTokens: config.maxOutputTokens ? String(config.maxOutputTokens) : "",
    tools: Boolean(compat.tools),
    streaming: compat.streaming !== false,
    jsonMode: Boolean(compat.jsonMode),
    vision: Boolean(compat.vision),
    modelsEndpoint: compat.modelsEndpoint !== false,
    harnessProvider: String(config.provider ?? ""),
    harnessKind: String(config.harness ?? "opencode"),
    enabled: provider.enabled,
  };
}

const trimUrl = (value: string) => value.trim().replace(/\/$/, "");

/**
 * The config a draft saves. On edit it is merged into the stored config, so fields the
 * form does not show (headers, request params, other flags and settings) survive.
 */
export function renderConfig(draft: ProviderDraft, existing?: unknown): Record<string, unknown> {
  const editing = existing !== undefined && existing !== null;
  const limit = (value: string) => (value.trim() ? Number(value) : undefined);
  // On edit a cleared limit is sent as undefined, so the merge drops the stored value
  // (JSON leaves the key out) instead of keeping it.
  const limits = editing
    ? { contextWindow: limit(draft.contextWindow), maxOutputTokens: limit(draft.maxOutputTokens) }
    : {
        ...(draft.contextWindow ? { contextWindow: Number(draft.contextWindow) } : {}),
        ...(draft.maxOutputTokens ? { maxOutputTokens: Number(draft.maxOutputTokens) } : {}),
      };
  // An Anthropic provider stored without a base URL uses the default; writing the default
  // in would count as a changed endpoint, and the API then asks for the API key again.
  const storedBaseUrl = editing ? String(asRecord(existing).baseUrl ?? "").trim() : "";
  const anthropicBaseUrl =
    trimUrl(draft.baseUrl) || (editing && !storedBaseUrl ? undefined : ANTHROPIC_BASE_URL);
  const compatFlags = {
    tools: draft.tools,
    streaming: draft.streaming,
    jsonMode: draft.jsonMode,
    vision: draft.vision,
    modelsEndpoint: draft.modelsEndpoint,
  };
  // The catalog lives in `settings.models` for every kind. On edit it is always sent, so
  // clearing the list sticks; the merge keeps any other settings.
  const catalog = editing || draft.models.length ? { settings: { models: draft.models } } : {};
  const rendered =
    draft.kind === "anthropic"
      ? { baseUrl: anthropicBaseUrl, model: draft.model.trim(), ...limits, ...catalog }
      : draft.kind === "openai_compatible"
        ? {
            baseUrl: trimUrl(draft.baseUrl),
            model: draft.model.trim(),
            ...limits,
            // On create these empty maps are part of the request shape; on edit they
            // would overwrite stored values, so leave them to the merge.
            ...(editing ? {} : { headers: {}, requestParams: {} }),
            compat: editing
              ? compatFlags
              : { chatCompletions: true, responsesApi: false, embeddings: false, ...compatFlags },
            ...catalog,
          }
        : {
            harness: draft.harnessKind,
            provider: draft.harnessProvider.trim() || undefined,
            model: draft.model.trim() || undefined,
            ...catalog,
          };
  return mergeProviderConfig(editing ? asRecord(existing) : null, rendered);
}

/** The body of `POST /providers/probe` for an endpoint draft that is not saved yet. */
export function probeBody(draft: ProviderDraft) {
  return {
    kind: draft.kind,
    config:
      draft.kind === "anthropic"
        ? { baseUrl: trimUrl(draft.baseUrl) || ANTHROPIC_BASE_URL, model: draft.model.trim() || "discover" }
        : {
            baseUrl: trimUrl(draft.baseUrl),
            model: draft.model.trim() || "discover",
            headers: {},
            compat: {
              chatCompletions: true,
              responsesApi: false,
              tools: draft.tools,
              streaming: draft.streaming,
              jsonMode: draft.jsonMode,
              vision: draft.vision,
              embeddings: false,
              modelsEndpoint: draft.modelsEndpoint,
            },
          },
    credential: draft.credential.trim() || undefined,
  };
}

export type DraftSection = "type" | "connection" | "models" | "limits";

/** The form field a problem belongs to, so the message can sit next to it. */
export type DraftField =
  | "name"
  | "baseUrl"
  | "credential"
  | "harnessKind"
  | "harnessProvider"
  | "model"
  | "contextWindow"
  | "maxOutputTokens";

export interface DraftIssue {
  section: DraftSection;
  field?: DraftField;
  message: string;
}

/** Problems that stop a draft from saving, by form section and field. */
export function draftIssues(draft: ProviderDraft): DraftIssue[] {
  const issues: DraftIssue[] = [];
  if (!draft.name.trim()) issues.push({ section: "connection", field: "name", message: "Enter a name." });
  if (draft.kind === "openai_compatible") {
    const url = draft.baseUrl.trim();
    if (!url) issues.push({ section: "connection", field: "baseUrl", message: "Enter the base URL." });
    else if (!/^https?:\/\/\S+$/i.test(url)) {
      issues.push({ section: "connection", field: "baseUrl", message: "The base URL must start with https:// or http://." });
    } else if (url.includes("YOUR-RESOURCE")) {
      issues.push({
        section: "connection",
        field: "baseUrl",
        message: "Replace YOUR-RESOURCE in the base URL with your Azure resource name.",
      });
    }
  }
  if (draft.kind !== "harness_managed" && !draft.model.trim()) {
    issues.push({ section: "models", field: "model", message: "Choose a default model. Import model list can fill the choices." });
  }
  if (draft.kind === "harness_managed" && !draft.harnessKind) {
    issues.push({ section: "connection", field: "harnessKind", message: "Choose the harness." });
  }
  for (const [key, label] of [
    ["contextWindow", "Context window"],
    ["maxOutputTokens", "Max output"],
  ] as const) {
    const value = draft[key].trim();
    if (value && !(Number.isInteger(Number(value)) && Number(value) > 0)) {
      issues.push({ section: "limits", field: key, message: `${label} must be a whole number of tokens.` });
    } else if (key === "contextWindow" && value && Number(value) < 128) {
      issues.push({ section: "limits", field: key, message: "Context window must be at least 128 tokens." });
    }
  }
  return issues;
}

/**
 * A server path without the optional `config.` prefix. The API names config fields bare
 * (`baseUrl`, `model`, `provider`), as `validate_provider_config` reports them.
 */
const configKey = (path: string) => path.replace(/^config\./, "");

/** The form field a server validation path points at, when it is one the form shows. */
export function fieldOfPath(path: string): DraftField | undefined {
  if (/^name\b/.test(path)) return "name";
  if (/^credential\b/.test(path)) return "credential";
  const key = configKey(path);
  if (/^baseUrl\b/.test(key)) return "baseUrl";
  if (/^harness\b/.test(key)) return "harnessKind";
  if (/^provider\b/.test(key)) return "harnessProvider";
  if (/^model\b/.test(key)) return "model";
  if (/^contextWindow\b/.test(key)) return "contextWindow";
  if (/^maxOutputTokens\b/.test(key)) return "maxOutputTokens";
  return undefined;
}

/** The form section a server validation path belongs to; the rest is about the connection. */
export function sectionOfPath(path: string): DraftSection {
  const key = configKey(path);
  if (/^kind\b/.test(key)) return "type";
  if (/^(model|settings)\b/.test(key)) return "models";
  if (/^(contextWindow|maxOutputTokens|compat)\b/.test(key)) return "limits";
  return "connection";
}

/** The outcome of a connection test: stored on the provider, or just run in a form. */
export interface TestResult {
  ok: boolean;
  latencyMs?: number;
  modelCount?: number;
  error?: string;
  at: number;
}

/** The stored test of a provider in the shape the pages use. */
export function storedTest(provider: Pick<ProviderLike, "lastTest">): TestResult | null {
  const test = provider.lastTest;
  if (!test) return null;
  const at = new Date(test.at).getTime();
  return {
    ok: test.ok,
    latencyMs: test.latencyMs,
    modelCount: test.modelCount,
    error: test.error ?? undefined,
    at: Number.isNaN(at) ? 0 : at,
  };
}

/**
 * - `reachable`: the last test listed models.
 * - `failing`: the last test failed.
 * - `untested`: an endpoint nobody tested since its base URL or credential last changed.
 * - `harness`: the harness signs in itself, so ORBIT cannot test it.
 * - `disabled`: turned off; wins over everything else.
 */
export type ProviderState = "reachable" | "failing" | "untested" | "harness" | "disabled";

export function providerState(
  provider: Pick<ProviderLike, "enabled" | "kind" | "lastTest">,
): ProviderState {
  if (!provider.enabled) return "disabled";
  if (provider.kind === "harness_managed") return "harness";
  const test = provider.lastTest;
  if (!test) return "untested";
  return test.ok ? "reachable" : "failing";
}

/**
 * Green means a test reached the endpoint, never just "switched on": an enabled provider
 * that nobody tested says so.
 */
export const PROVIDER_STATUS: Record<
  ProviderState,
  { label: string; tone: "success" | "danger" | "neutral"; shape: "solid" | "cross" | "slash" | "dashed" | "ring" }
> = {
  reachable: { label: "Reachable", tone: "success", shape: "solid" },
  failing: { label: "Test failed", tone: "danger", shape: "cross" },
  untested: { label: "Not tested", tone: "neutral", shape: "dashed" },
  harness: { label: "Enabled", tone: "neutral", shape: "solid" },
  disabled: { label: "Disabled", tone: "neutral", shape: "slash" },
};

/**
 * A test failure in plain words with what to check. The API reports a short category
 * ("endpoint refused (dns)", "endpoint returned status 401"); anything unrecognised is
 * shown as the API wrote it.
 */
export function explainTestError(error?: string | null): { message: string; check?: string } {
  const raw = (error ?? "").trim();
  if (!raw) return { message: "The endpoint did not answer." };
  const status = /status (\d{3})/.exec(raw)?.[1];
  if (status === "401" || status === "403") {
    return { message: `The endpoint rejected the credential (HTTP ${status}).`, check: "Check the credential." };
  }
  if (status === "404") {
    return {
      message: "The endpoint has no model list at this address (HTTP 404).",
      check: "Check the base URL, or turn off Models endpoint under Limits if it has none.",
    };
  }
  if (status) return { message: `The endpoint answered with HTTP ${status}.`, check: "Check the base URL and the endpoint itself." };
  if (/\(dns\)/.test(raw)) return { message: "The host name does not resolve.", check: "Check the base URL." };
  if (/\(blocked\)/.test(raw)) {
    return {
      message: "ORBIT's outbound policy does not allow this address.",
      check: "Whoever installed ORBIT can allow the host in its outbound policy. Or use another base URL.",
    };
  }
  if (/\(not_listed\)/.test(raw)) {
    return {
      message: "This installation only reaches addresses on its allowed list, and this one is not on it.",
      check: "Ask the person who runs this ORBIT installation to add the host, or use another base URL.",
    };
  }
  if (/\(invalid\)/.test(raw)) return { message: "The base URL is not a valid address.", check: "Check the base URL." };
  if (/\(timeout\)/.test(raw)) {
    return { message: "The endpoint did not answer within 10 seconds.", check: "Check that it is running and reachable from ORBIT." };
  }
  if (/\(tls\)/.test(raw)) return { message: "The TLS certificate was not accepted.", check: "Check the certificate, or the https:// in the base URL." };
  if (/\(connect\)/.test(raw)) {
    return { message: "Nothing accepted the connection.", check: "Check the host and port in the base URL." };
  }
  if (/no \/models endpoint/.test(raw)) {
    return { message: "This provider is marked as having no model list, so it cannot be tested.", check: "Turn on Models endpoint under Limits." };
  }
  return { message: raw };
}

/** What importing a fetched model list would change in the catalog. */
export function catalogDiff(current: string[], fetched: string[], defaultModel: string) {
  const before = new Set(current);
  const after = new Set(fetched);
  const added = fetched.filter((model) => !before.has(model)).length;
  const removed = current.filter((model) => !after.has(model)).length;
  const keepsDefault = !defaultModel || after.has(defaultModel);
  return { added, removed, unchanged: added === 0 && removed === 0, keepsDefault, nextDefault: keepsDefault ? defaultModel : (fetched[0] ?? "") };
}

/** Where the provider is reached: the base URL, or the harness that owns it. */
export function endpointLabel(provider: Pick<ProviderLike, "kind" | "config">): string {
  const config = asRecord(provider.config);
  if (provider.kind === "harness_managed") {
    const harness = HARNESS_LABEL[String(config.harness)] ?? String(config.harness ?? "a harness");
    return config.provider ? `${harness} · ${String(config.provider)}` : harness;
  }
  return String(config.baseUrl ?? "") || (provider.kind === "anthropic" ? ANTHROPIC_BASE_URL : "No base URL");
}

/** A test's round trip, never the nonsensical "0 ms" a local endpoint rounds down to. */
export const latencyLabel = (ms: number | undefined) => (ms && ms > 0 ? `${ms} ms` : "under 1 ms");

export { plural } from "./plural.ts";
