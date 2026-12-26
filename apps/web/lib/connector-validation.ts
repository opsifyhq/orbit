/**
 * Client-side connector rule for Agent Studio (#260), matching the domain rule: a
 * connector binding is either absent, or enabled with a concrete connection. The API
 * validates the same thing and returns `spec.connectors[i].connectionId` on failure.
 * This helper only adds the field-level error; shape validation stays in the shared Zod
 * contract.
 */
export type ConnectorBindingValue = {
  connector: string;
  connectionId?: string | null;
  alias?: string | null;
  capabilities?: string[];
};

export type ConnectorFieldIssue = { path: string; message: string };

const ALIAS = /^[a-z][a-z0-9_]{0,23}$/;

/** A blank picker value counts as missing, whether it is null, undefined or "". */
export function connectorIssues(
  bindings: readonly ConnectorBindingValue[],
): ConnectorFieldIssue[] {
  const issues: ConnectorFieldIssue[] = [];
  const counts = new Map<string, number>();
  for (const binding of bindings) {
    counts.set(binding.connector, (counts.get(binding.connector) ?? 0) + 1);
  }
  const connections = new Set<string>();
  const aliases = new Set<string>();
  bindings.forEach((binding, index) => {
    if (!binding.connectionId?.trim()) {
      issues.push({
        path: `spec.connectors[${index}].connectionId`,
        message: "Choose a connection for this connector",
      });
    } else {
      const key = `${binding.connector}::${binding.connectionId.trim()}`;
      if (connections.has(key)) {
        issues.push({
          path: `spec.connectors[${index}].connectionId`,
          message: "This connection is already bound for this connector",
        });
      }
      connections.add(key);
    }
    const alias = binding.alias?.trim();
    if (binding.alias != null && !alias) {
      issues.push({ path: `spec.connectors[${index}].alias`, message: "Alias cannot be blank" });
    }
    if (alias) {
      if (!ALIAS.test(alias)) {
        issues.push({
          path: `spec.connectors[${index}].alias`,
          message: "Use 1–24 lowercase letters, digits or underscores, starting with a letter",
        });
      }
      const key = `${binding.connector}::${alias}`;
      if (aliases.has(key)) {
        issues.push({
          path: `spec.connectors[${index}].alias`,
          message: "This alias is already used for this connector",
        });
      }
      aliases.add(key);
    }
    if ((counts.get(binding.connector) ?? 0) > 1 && !alias) {
      issues.push({
        path: `spec.connectors[${index}].alias`,
        message: "Every binding of a connector used more than once needs a unique alias",
      });
    }
  });
  return issues;
}

/** Zod uses dot-separated indices; the API envelope uses `field[0].name`. */
export function formatValidationPath(path: readonly PropertyKey[]): string {
  return path.reduce<string>((result, segment) => {
    if (typeof segment === "number") return `${result}[${segment}]`;
    const key = typeof segment === "symbol" ? (segment.description ?? "") : segment;
    return result ? `${result}.${key}` : key;
  }, "");
}

/** The steps `repo.deliver` carries out: each must be allowed next to it, or the request is refused (#672). */
const DELIVERY_STEPS = ["repo.commit", "repo.push", "pulls.create", "merge_requests.create"];

/**
 * The line under the capability list of a code host: what the combined request is for, and
 * which of its steps are still missing once it is ticked. Null for a connector without it.
 */
export function deliverHint(
  capabilities: ReadonlyArray<{ id: string; name: string }>,
  selected: readonly string[],
): { text: string; missing: boolean } | null {
  const deliver = capabilities.find((capability) => capability.id === "repo.deliver");
  if (!deliver) return null;
  const steps = capabilities.filter((capability) => DELIVERY_STEPS.includes(capability.id));
  const list = (items: typeof steps) =>
    items.map((item) => item.name).join(", ").replace(/, ([^,]*)$/, " and $1");
  const missing = steps.filter((step) => !selected.includes(step.id));
  if (selected.includes(deliver.id) && missing.length) {
    return {
      text: `"${deliver.name}" is refused until ${list(missing)} ${missing.length === 1 ? "is" : "are"} allowed too.`,
      missing: true,
    };
  }
  return {
    text: `"${deliver.name}" asks for one review instead of three. It works only when ${list(steps)} are allowed too.`,
    missing: false,
  };
}
