/** A JSON-schema property, narrowed to what the connection form needs to coerce a value. */
export type ConfigProperty = { type?: string };

export type ConfigFieldResult = {
  configText: string;
  error?: string;
};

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
  } else if (property?.type === "object" || property?.type === "array") {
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

const trimUrl = (value: string) => value.trim().replace(/\/+$/, "");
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

export type ConnectionSection = "service" | "account" | "capabilities" | "advanced";

/**
 * The Connection Studio section an API validation path belongs to. The API names config
 * fields bare (`baseUrl`, `namespaces`); the URL and Kubernetes fields sit under Account,
 * while a clone host and resource overrides are only edited in Advanced config.
 */
export function connectionSectionOfPath(path: string): ConnectionSection {
  const key = path.replace(/^config\./, "").split(/[.[]/)[0];
  if (key === "connectorSlug" || key === "connector") return "service";
  if (key === "scopes" || key === "capabilities") return "capabilities";
  if (key === "config" || key === "cloneBaseUrl" || key === "allowedResources") return "advanced";
  return "account";
}
