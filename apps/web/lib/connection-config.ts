import { trimUrl } from "./utils.ts";

/** A JSON-schema property, narrowed to what the connection form needs to coerce a value. */
export type ConfigProperty = { type?: string };

export type ConfigFieldResult = {
  configText: string;
  error?: string;
};

/**
 * Read a list field as typed: entries separated by commas, or a pasted JSON list. Null when
 * the text names no entry it can read: an empty list can mean "no limit", so only an empty
 * field (or `[]`) may give one.
 */
export function parseList(text: string): string[] | null {
  const clean = text.trim();
  if (clean === "" || clean === "[]") return [];
  let items: unknown = clean.split(",");
  if (clean.startsWith("[")) {
    try {
      items = JSON.parse(clean);
    } catch {
      return null;
    }
  }
  if (!Array.isArray(items) || !items.every((item) => typeof item === "string")) return null;
  const entries = items.map((item) => item.trim()).filter(Boolean);
  return entries.length ? entries : null;
}

/** A stored list as {@link parseList} reads it; JSON where an entry holds a comma. */
export function formatList(value: unknown): string {
  if (value === undefined || value === null) return "";
  if (typeof value === "string") return value;
  return Array.isArray(value) && value.every((item) => typeof item === "string" && !item.includes(","))
    ? value.join(", ")
    : JSON.stringify(value);
}

/**
 * The config as the connection page shows it: a code host's repository limit in words, also
 * when there is none. A value the broker ignores (not a list of names) is not shown as a limit.
 */
export function describeLimit(slug: string, config: Record<string, unknown>): Record<string, unknown> {
  if (slug !== "github" && slug !== "gitlab") return config;
  const [key, noun] = slug === "github" ? ["allowedRepositories", "repository"] : ["allowedProjects", "project"];
  const list = config[key];
  const entries = Array.isArray(list) ? list.filter((item) => typeof item === "string" && item.trim()) : [];
  return { ...config, [key]: entries.join(", ") || `Any ${noun}` };
}

/**
 * Change one key in a raw JSON config, leaving every other key as it was.
 *
 * On invalid JSON the original text is returned with an error instead of being
 * replaced with `{}`; otherwise typing in a schema field would silently erase
 * the rest of the config.
 */
export function setConfigField(
  configText: string,
  key: string,
  raw: string,
  property?: ConfigProperty,
): ConfigFieldResult {
  let parsed: unknown;
  try {
    parsed = JSON.parse(configText || "{}");
  } catch {
    return { configText, error: "Config is not valid JSON. Fix it before changing a field." };
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return { configText, error: "Config must be a JSON object before changing a field." };
  }

  const config = { ...(parsed as Record<string, unknown>) };
  if (raw === "") {
    delete config[key];
  } else if (property?.type === "number" || property?.type === "integer") {
    const value = Number(raw);
    if (!Number.isFinite(value)) return { configText, error: "Enter a valid number for this field." };
    config[key] = value;
  } else if (property?.type === "boolean") {
    config[key] = raw === "true";
  } else if (property?.type === "array") {
    const list = parseList(raw);
    if (!list) return { configText, error: "This is not a complete list." };
    config[key] = list;
  } else if (property?.type === "object") {
    try {
      config[key] = JSON.parse(raw) as unknown;
    } catch {
      return { configText, error: "Enter valid JSON for this field." };
    }
  } else {
    config[key] = raw;
  }

  return { configText: JSON.stringify(config, null, 2) };
}

const gitlabRoot = (value: string) => trimUrl(value).replace(/\/api\/v4$/, "");

/**
 * The URL field's value for a stored config. For GitLab it is the instance the API base
 * names: a clone host set apart from it (`cloneBaseUrl`) stays in Advanced config.
 */
export function urlFromConfig(slug: string, config: Record<string, unknown>): string {
  if (slug === "gitlab") {
    const base = typeof config.baseUrl === "string" ? config.baseUrl : "";
    return gitlabRoot(base || (typeof config.cloneBaseUrl === "string" ? config.cloneBaseUrl : ""));
  }
  if (slug === "webhook") return String(config.url ?? "");
  return "";
}

/**
 * Write the URL field into the config, but only when it differs from `startUrl`, the value
 * it was filled with. Saving untouched would rewrite stored URL fields, and the API asks for
 * the credential again whenever a URL field changes. For GitLab the API base follows the
 * field, and the clone host only where it was the same host: a separate clone host, or none
 * (the worker then clones from the API host), is kept as stored.
 */
export function applyUrl(
  slug: string,
  config: Record<string, unknown>,
  url: string,
  startUrl: string,
): Record<string, unknown> {
  const clean = trimUrl(url);
  if (!clean || clean.toLowerCase() === trimUrl(startUrl).toLowerCase()) return config;
  if (slug === "gitlab") {
    const root = gitlabRoot(clean);
    if (root.toLowerCase() === gitlabRoot(startUrl).toLowerCase()) return config;
    const clone = typeof config.cloneBaseUrl === "string" ? trimUrl(config.cloneBaseUrl) : "";
    const cloneFollows = clone !== "" && clone.toLowerCase() === gitlabRoot(startUrl).toLowerCase();
    return { ...config, baseUrl: `${root}/api/v4`, ...(cloneFollows ? { cloneBaseUrl: root } : {}) };
  }
  if (slug === "webhook") return { ...config, url: clean };
  return config;
}

/** What is wrong with an empty URL field, or null when it may be empty. */
export function emptyUrlError(slug: string, url: string, startUrl: string): string | null {
  if (url.trim()) return null;
  if (slug === "webhook") return "Enter the webhook URL.";
  // Without this, Save would keep the old address and still say that it saved.
  return startUrl ? "Enter the URL. An address that is set can be changed, not removed." : null;
}

/** Kubernetes settings that apply when present, so a cleared field must leave no empty text. */
export function withoutBlankKubernetesFields(config: Record<string, unknown>): Record<string, unknown> {
  const optional = ["context", "caCert", "defaultNamespace"];
  return Object.fromEntries(
    Object.entries(config).filter(
      ([key, value]) => !(optional.includes(key) && typeof value === "string" && !value.trim()),
    ),
  );
}

export type ConnectionSection = "service" | "account" | "capabilities" | "advanced";

/**
 * The Connection Studio section an API validation path belongs to. The API names config
 * fields bare (`baseUrl`, `namespaces`); the URL and Kubernetes fields sit under Account,
 * while a clone host, GitLab's limits and resource overrides are only edited in Advanced
 * config.
 */
export function connectionSectionOfPath(path: string): ConnectionSection {
  const key = path.replace(/^config\./, "").split(/[.[]/)[0];
  if (key === "connectorSlug" || key === "connector") return "service";
  if (key === "scopes" || key === "capabilities") return "capabilities";
  if (["config", "cloneBaseUrl", "allowedProjects", "allowedGroups", "allowedResources"].includes(key)) return "advanced";
  return "account";
}
