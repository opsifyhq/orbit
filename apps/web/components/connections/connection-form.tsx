"use client";

import { createContext, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import Link from "next/link";
import { Plug } from "lucide-react";

import {
  OrganizationVisibilityNote,
  useAccessControlAvailable,
  withoutAccessStep,
} from "@/components/access-control-available";
import {
  accessForSubmit,
  ResourceAccessFields,
  type ResourceAccessHandle,
  type ResourceSubmit,
} from "@/components/resource-access-fields";
import { Badge } from "@/components/ui/badge";
import {
  SectionCard,
  SectionPills,
  SectionRail,
  sectionNeighbours,
  type NavSection,
} from "@/components/ui/section-nav";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { CheckboxField } from "@/components/ui/checkbox";
import { ChoiceCard } from "@/components/ui/choice-card";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Select } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import {
  applyUrl,
  connectionSectionOfPath,
  emptyUrlError,
  formatList,
  parseList,
  setConfigField,
  urlFromConfig,
  withoutBlankKubernetesFields,
} from "@/lib/connection-config";
import {
  CREDENTIAL_HELP,
  EFFECT_GROUPS,
  URL_CONNECTORS,
  defaultConfig,
  allowedKubernetesResources,
  urlError,
  type Capability,
  type ConfigSchema,
  type ConnectionInput,
} from "@/lib/connections";
import { useConnectionUsage } from "@/lib/connection-usage";
import { limitedAgents } from "@/lib/connection-usage-meta";
import { capabilityLabel, effectLabel, effectTone, humanizeIdentifier } from "@/lib/presentation";
import { tallyEffects, tallySummary } from "@/lib/connection-list";
import { deliverHint } from "@/lib/connector-validation";
import type { ConnectionView } from "@/lib/types";
import { useUnsavedChanges } from "@/lib/use-unsaved-changes";
import { kubernetesAuthMode as authModeOf, kubernetesCredentialIssue } from "@/lib/kubernetes-credential";

const KUBERNETES_CONFIG_KEYS = new Set([
  "authMode",
  "apiServer",
  "context",
  "namespaces",
  "defaultNamespace",
  "allowedResources",
  "caCert",
]);

type SectionId = "service" | "account" | "capabilities" | "advanced" | "sharing";

const SECTION_TITLES: Record<SectionId, string> = {
  service: "Service",
  account: "Account",
  capabilities: "Capabilities",
  advanced: "Advanced",
  sharing: "Access control",
};
const SECTION_ORDER: SectionId[] = ["service", "account", "capabilities", "advanced", "sharing"];
const isSectionId = (value: string): value is SectionId => (SECTION_ORDER as string[]).includes(value);

type Connector = {
  slug: string;
  name: string;
  description: string;
  capabilities: unknown;
  configSchema: unknown;
  auth: unknown;
  /** False when agents cannot call this service as tools yet. */
  agentTools?: boolean;
};

interface Issue {
  section: SectionId;
  message: string;
}

/**
 * The sections this form has. Access control is left out when the license leaves nothing
 * to choose in it; the last section then says who can see the item (phones).
 */
const SectionOrderContext = createContext<{ order: SectionId[]; accessNote: boolean }>({
  order: SECTION_ORDER,
  accessNote: false,
});

function FormSection({
  id,
  active,
  go,
  description,
  keepMounted,
  children,
}: {
  id: SectionId;
  active: SectionId;
  go: (id: SectionId) => void;
  description: string;
  /** Hide instead of unmounting, for a section whose own state Save still reads. */
  keepMounted?: boolean;
  children: ReactNode;
}) {
  const { order, accessNote } = useContext(SectionOrderContext);
  return (
    <SectionCard
      id={id}
      active={active}
      title={SECTION_TITLES[id]}
      description={description}
      onGo={go}
      keepMounted={keepMounted}
      {...sectionNeighbours(order, SECTION_TITLES, id)}
    >
      {children}
      {accessNote && order[order.length - 1] === id ? <OrganizationVisibilityNote className="lg:hidden" /> : null}
    </SectionCard>
  );
}

/**
 * Connection Studio: the same one-section-at-a-time form as Agent Studio. Pick the
 * service, give the account and its credential, then allow capabilities by what they
 * can do. The credential is write-only: it is sent when entered and never shown.
 */
export function ConnectionForm({
  connection,
  connectors,
  initialConnector,
  submitLabel,
  submitting,
  onSubmit,
  cancelHref,
  serverIssues = [],
}: {
  connection?: ConnectionView;
  connectors: Connector[];
  initialConnector?: string;
  submitLabel: string;
  submitting?: boolean;
  onSubmit: ResourceSubmit<ConnectionInput>;
  cancelHref: string;
  /** What the API refused on the last save, placed in the section that shows it. */
  serverIssues?: Array<{ path: string; message: string }>;
}) {
  const editing = Boolean(connection);
  const firstSlug =
    connection?.connectorSlug ??
    // No service is chosen for the user: a new connection starts on the Service section.
    (initialConnector && connectors.some((item) => item.slug === initialConnector) ? initialConnector : "");
  const startConfig = connection ? ((connection.config ?? {}) as Record<string, unknown>) : defaultConfig(firstSlug);

  const [connectorSlug, setConnectorSlug] = useState(firstSlug);
  // A new connection starts unnamed; the placeholder suggests a name for its service.
  const [name, setName] = useState(connection?.name ?? "");
  const [credential, setCredential] = useState("");
  const [kubeconfigName, setKubeconfigName] = useState("");
  const [scopes, setScopes] = useState<string[]>(connection?.scopes ?? []);
  const [configText, setConfigText] = useState(JSON.stringify(startConfig, null, 2));
  const [configError, setConfigError] = useState<string | null>(null);
  // List fields as typed. Text that reads as a list goes into configText at once; other text
  // blocks Save until it is corrected, so an older list is never saved in its place.
  const [listText, setListText] = useState<Record<string, string>>({});
  const [url, setUrl] = useState(urlFromConfig(firstSlug, startConfig));
  // What the URL field was filled with: Save writes it into the config only once it changed.
  const [startUrl, setStartUrl] = useState(url);
  // Access is stored separately; keep pending access edits in the unsaved state too.
  const [accessDirty, setAccessDirty] = useState(false);
  const accessRef = useRef<ResourceAccessHandle>(null);

  const connector = connectors.find((item) => item.slug === connectorSlug);
  const capabilities = (connector?.capabilities ?? []) as Capability[];
  const schema = (connector?.configSchema ?? {}) as ConfigSchema;
  const usesUrl = URL_CONNECTORS.includes(connectorSlug);
  const schemaFields = usesUrl
    ? []
    : // URL keys are hidden only where the URL field above writes them (GitLab, webhook);
      // elsewhere, such as GitHub's baseUrl for Enterprise or a proxy, they are plain fields.
      Object.entries(schema.properties ?? {}).filter(
        ([key]) =>
          !(connectorSlug === "kubernetes" && KUBERNETES_CONFIG_KEYS.has(key)),
      );
  const parsedConfig = useMemo(() => {
    try {
      const value = JSON.parse(configText || "{}");
      return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
    } catch {
      return null;
    }
  }, [configText]);

  const isKubernetes = connectorSlug === "kubernetes";
  const effectiveResources = isKubernetes
    ? allowedKubernetesResources(parsedConfig?.allowedResources, scopes, connection?.scopes ?? [])
    : [];
  const kubernetesAuthMode = isKubernetes ? String(parsedConfig?.authMode ?? "service_account") : "";

  useUnsavedChanges({ connectorSlug, name, credential, scopes, configText, url, listText, accessDirty });

  // The credential field holds a token or a kubeconfig depending on the mode. Switching mode
  // (in the select or in Advanced config) drops what was entered for the other one.
  const previousAuthMode = useRef(kubernetesAuthMode);
  useEffect(() => {
    // Half-typed Advanced JSON does not parse; that is not a mode change.
    if (isKubernetes && !parsedConfig) return;
    if (previousAuthMode.current === kubernetesAuthMode) return;
    previousAuthMode.current = kubernetesAuthMode;
    setCredential("");
    setKubeconfigName("");
  }, [kubernetesAuthMode, parsedConfig === null]);

  function setKubernetesConfig(patch: Record<string, unknown>) {
    if (!parsedConfig) return;
    setConfigText(JSON.stringify({ ...parsedConfig, ...patch }, null, 2));
    setConfigError(null);
  }

  // Services an agent can use are offered first. The rest (no agent tools yet, or the
  // test double) appear on request, when editing one, or when a link asked for one.
  const readyConnector = (item: Connector) => item.agentTools !== false && item.slug !== "mock";
  const laterConnectors = connectors.filter((item) => !readyConnector(item));
  const [showLater, setShowLater] = useState(false);
  const shownConnectors =
    showLater || editing
      ? connectors
      : connectors.filter((item) => readyConnector(item) || item.slug === connectorSlug);

  function chooseConnector(slug: string) {
    if (editing || slug === connectorSlug) return;
    setConnectorSlug(slug);
    setScopes([]);
    const config = defaultConfig(slug);
    setConfigText(JSON.stringify(config, null, 2));
    setListText({});
    setConfigError(null);
    // A credential belongs to the service it was typed for.
    setCredential("");
    setUrl(urlFromConfig(slug, config));
    setStartUrl(urlFromConfig(slug, config));
  }

  function setSchemaField(key: string, value: string) {
    const result = setConfigField(configText, key, value, schema.properties?.[key]);
    if (result.error) {
      setConfigError(result.error);
      return;
    }
    setConfigError(null);
    setConfigText(result.configText);
  }
  const schemaValue = (key: string) => {
    const value = parsedConfig?.[key];
    if (value === undefined || value === null) return "";
    return typeof value === "object" ? JSON.stringify(value) : String(value);
  };
  function setListField(key: string, text: string) {
    setListText((current) => ({ ...current, [key]: text }));
    const result = setConfigField(configText, key, text, { type: "array" });
    if (!result.error) setConfigText(result.configText);
  }
  const listValue = (key: string) => listText[key] ?? formatList(parsedConfig?.[key]);
  const listError = (key: string) =>
    parseList(listText[key] ?? "") ? undefined : "This is not a complete list.";
  const toggleScope = (id: string, checked: boolean) =>
    setScopes((current) => (checked ? [...new Set([...current, id])] : current.filter((scope) => scope !== id)));

  // ------------------------------------------------------------------ validation
  const issues: Issue[] = [];
  if (!connector) issues.push({ section: "service", message: "Choose a service." });
  if (!name.trim()) issues.push({ section: "account", message: "Enter a name." });
  const badUrl = usesUrl ? (urlError(url) ?? emptyUrlError(connectorSlug, url, startUrl)) : null;
  if (badUrl) issues.push({ section: "account", message: badUrl });
  for (const key of schema.required ?? []) {
    if (!usesUrl && schemaValue(key) === "") {
      issues.push({ section: "account", message: `Enter ${schema.properties?.[key]?.title ?? humanizeIdentifier(key)}.` });
    }
  }
  // A connection made before limits existed may have none; one made or limited here keeps one.
  const noLimitYet = editing && !connection?.scopes.length;
  if (capabilities.length && !scopes.length && !noLimitYet) {
    issues.push({ section: "capabilities", message: "Allow at least one capability." });
  }
  if (!parsedConfig) issues.push({ section: "advanced", message: "The configuration must be a JSON object." });
  const storedAuthMode = authModeOf(connection?.config as Record<string, unknown> | undefined);
  const credentialIssue = kubernetesAuthMode
    ? kubernetesCredentialIssue({
        editing: editing && Boolean(connection?.hasCredential),
        storedMode: storedAuthMode,
        mode: authModeOf(parsedConfig),
        credential,
      })
    : null;
  // Whether the stored credential still applies (a Kubernetes one only in its own mode).
  const storedCredential = editing && Boolean(connection?.hasCredential) && (!isKubernetes || storedAuthMode === authModeOf(parsedConfig));
  if (credentialIssue) issues.push({ section: "account", message: credentialIssue });
  if (configError) issues.push({ section: "account", message: configError });
  for (const key of Object.keys(listText)) {
    const error = listError(key);
    if (error) {
      issues.push({ section: "account", message: `${schema.properties?.[key]?.title ?? humanizeIdentifier(key)}: ${error}` });
    }
  }
  const [showIssues, setShowIssues] = useState(false);
  // What the API refused stays listed until the form changes or the next save.
  const [refused, setRefused] = useState<Issue[]>([]);
  useEffect(() => {
    if (!serverIssues.length) return;
    const placed = serverIssues.map((issue) => ({ section: connectionSectionOfPath(issue.path), message: issue.message }));
    setRefused(placed);
    setShowIssues(true);
    go(placed[0].section);
    // Keyed on the server answer alone: only a new one re-opens a section.
  }, [serverIssues]);
  useEffect(() => setRefused([]), [connectorSlug, name, credential, scopes, configText, url, listText]);
  const shownIssues = [...issues, ...refused];
  const issueCount = (id: SectionId) => (showIssues ? shownIssues.filter((issue) => issue.section === id).length : 0);

  // ------------------------------------------------------------------ sections
  const [active, setActive] = useState<SectionId>(editing || initialConnector ? "account" : "service");
  const [focusRequest, setFocusRequest] = useState(0);
  // Team and private access are licensed. Without the license the section would hold one
  // sentence, so it is not a step; one line by the save button says who can see the connection.
  const access = useAccessControlAvailable();
  const accessNote = !access.loading && !access.available;
  const order = withoutAccessStep(SECTION_ORDER, "sharing", access.available);
  useEffect(() => {
    if (accessNote && active === "sharing") setActive(editing || initialConnector ? "account" : "service");
  }, [accessNote, active, editing, initialConnector]);
  useEffect(() => {
    const sync = () => {
      const fromHash = window.location.hash.replace(/^#/, "");
      if (isSectionId(fromHash)) setActive(fromHash);
    };
    sync();
    window.addEventListener("hashchange", sync);
    return () => window.removeEventListener("hashchange", sync);
  }, []);
  useEffect(() => {
    if (!focusRequest) return;
    const node = document.getElementById(`section-${active}`);
    node?.scrollIntoView({ block: "start" });
    node
      ?.querySelector<HTMLElement>("[role=radio][aria-checked=true], input:not([type=hidden]):not(:disabled), textarea, select")
      ?.focus({ preventScroll: true });
  }, [focusRequest, active]);
  function go(id: SectionId) {
    setActive(id);
    setFocusRequest((count) => count + 1);
    window.history.replaceState(null, "", `#${id}`);
  }

  async function submit() {
    if (issues.length) {
      setShowIssues(true);
      go(issues[0].section);
      return;
    }
    const access = accessForSubmit(accessRef.current);
    if (!access) return;
    const config = usesUrl
      ? applyUrl(connectorSlug, parsedConfig ?? {}, url, startUrl)
      : isKubernetes
        ? withoutBlankKubernetesFields(parsedConfig ?? {})
        : { ...(parsedConfig ?? {}) };
    if (isKubernetes) {
      // Derived from the selected capabilities on every save, unless Advanced config holds
      // a deliberate override (a list the loaded capabilities would not derive).
      config.allowedResources = effectiveResources;
    }
    await onSubmit(
      {
        connectorSlug,
        name: name.trim(),
        ...(credential ? { credential } : {}),
        scopes,
        config,
      },
      ...access,
    );
  }

  async function loadKubeconfig(file: File | undefined) {
    if (!file) return;
    setCredential(await file.text());
    setKubeconfigName(file.name);
  }

  // ------------------------------------------------------------------ summaries
  const configKeys = Object.keys(parsedConfig ?? {}).length;
  const summary: Record<SectionId, { value: string; missing?: boolean }> = {
    service: { value: connector?.name ?? "Not chosen", missing: !connector },
    account: {
      value: name.trim()
        ? `${name.trim()} · ${credential ? "new credential" : connection?.hasCredential ? "credential stored" : "no credential"}`
        : "Name not set",
      // GitHub and GitLab can be read without a token when public, so it is flagged, not refused.
      missing: !name.trim() || (connectorSlug in CREDENTIAL_HELP && !credential && !connection?.hasCredential),
    },
    capabilities: {
      value: !capabilities.length
        ? "None to choose"
        : !scopes.length && noLimitYet
          ? "No limit"
          : `${scopes.length} of ${capabilities.length} allowed`,
      missing: capabilities.length > 0 && scopes.length === 0 && !noLimitYet,
    },
    advanced: { value: configKeys ? `${configKeys} config ${configKeys === 1 ? "key" : "keys"}` : "Defaults" },
    sharing: { value: editing ? "Who can see and use it" : "Saved with the connection" },
  };

  const navSections: NavSection<SectionId>[] = order.map((id) => ({
    id,
    title: SECTION_TITLES[id],
    value: summary[id].value,
    missing: summary[id].missing,
    problems: issueCount(id),
  }));
  const sectionNav = (
    <SectionRail label="Connection sections" sections={navSections} active={active} onGo={go} wrapValues />
  );

  const sectionIssues = (id: SectionId) =>
    showIssues && shownIssues.some((issue) => issue.section === id) ? (
      <Callout tone="danger" title="Fix before saving">
        <ul className="list-disc space-y-0.5 pl-4">
          {shownIssues
            .filter((issue) => issue.section === id)
            .map((issue) => (
              <li key={issue.message}>{issue.message}</li>
            ))}
        </ul>
      </Callout>
    ) : null;

  return (
    <SectionOrderContext.Provider value={{ order, accessNote }}>
    <div className="pb-24 lg:pb-0">
      {/* Phones and tablets: the sections as a scrollable row of steps. */}
      <SectionPills label="Connection sections" sections={navSections} active={active} onGo={go} className="mb-4" />

      <div className="grid gap-6 lg:grid-cols-[15rem_minmax(0,1fr)] lg:items-start">
        <aside className="hidden lg:sticky lg:top-6 lg:block">
          {sectionNav}
          <div className="mt-4 space-y-2 border-t pt-4">
            {showIssues && shownIssues.length ? (
              <p className="text-[13px] text-destructive" role="status">
                {shownIssues.length} {shownIssues.length === 1 ? "issue needs" : "issues need"} fixing.
              </p>
            ) : null}
            <Button onClick={() => void submit()} loading={submitting} size="lg" className="w-full">
              {submitLabel}
            </Button>
            <Button asChild variant="ghost" className="w-full">
              <Link href={cancelHref}>Cancel</Link>
            </Button>
            <p className="text-[13px] text-muted-foreground">Credentials are encrypted at rest and never shown again.</p>
            {accessNote ? <OrganizationVisibilityNote /> : null}
          </div>
        </aside>

        <div className="min-w-0 max-w-3xl space-y-5">
          <FormSection
            id="service"
            active={active}
            go={go}
            description={editing ? "The service this connection belongs to. It cannot change after creation." : "Which service this connection is for."}
          >
            {sectionIssues("service")}
            <div role="radiogroup" aria-label="Service" className="choice-grid">
              {shownConnectors.map((item) => {
                const caps = (item.capabilities ?? []) as Capability[];
                const summary = tallySummary(tallyEffects(caps.map((cap) => cap.effect)));
                return (
                  <ChoiceCard
                    key={item.slug}
                    selected={connectorSlug === item.slug}
                    onSelect={() => chooseConnector(item.slug)}
                    disabled={editing && item.slug !== connectorSlug}
                    icon={<Plug />}
                    title={item.name}
                    description={
                      <>
                        <span className="line-clamp-2">{item.description}</span>
                        <span className="mt-1 block text-xs">{summary || "No capabilities"}</span>
                        {item.slug === "mock" ? (
                          <span className="mt-1 block text-xs">For the demo and for testing. It talks to nothing.</span>
                        ) : item.agentTools !== false ? null : (
                          <span className="mt-1 block text-xs">
                            No agent tools yet: worker variables can pass its credential to a run.
                          </span>
                        )}
                      </>
                    }
                  />
                );
              })}
            </div>
            {!editing && laterConnectors.length && !showLater ? (
              <button
                type="button"
                onClick={() => setShowLater(true)}
                className="text-[13px] font-medium text-primary underline-offset-4 hover:underline"
              >
                Show {laterConnectors.length} more that agents cannot use yet (
                {laterConnectors.map((item) => item.name).join(", ")})
              </button>
            ) : null}
          </FormSection>

          <FormSection id="account" active={active} go={go} description={`The ${connector?.name ?? "service"} account ORBIT uses, and how to reach it.`}>
            {sectionIssues("account")}
            <Field
              label="Name"
              htmlFor="connection-name"
              error={showIssues && !name.trim() ? "Enter a name." : undefined}
              hint="Shown when choosing a connection for an agent or team."
            >
              <Input id="connection-name" value={name} placeholder={`For example: Team ${connector?.name ?? "GitHub"}`} onChange={(event) => setName(event.target.value)} />
            </Field>
            {usesUrl ? (
              <Field
                label={connectorSlug === "gitlab" ? "GitLab URL" : "Webhook URL"}
                htmlFor="connection-url"
                error={showIssues ? badUrl : undefined}
                hint={
                  connectorSlug === "gitlab"
                    ? "The base URL. ORBIT adds /api/v4 for API calls. Git clone and push use the same host unless Advanced config sets cloneBaseUrl."
                    : "The endpoint ORBIT sends signed JSON to."
                }
              >
                <Input
                  id="connection-url"
                  className="font-mono"
                  value={url}
                  placeholder={connectorSlug === "gitlab" ? "https://gitlab.internal" : "https://example.com/hooks/orbit"}
                  onChange={(event) => setUrl(event.target.value)}
                  spellCheck={false}
                />
              </Field>
            ) : null}
            {isKubernetes && kubernetesAuthMode === "kubeconfig" ? (
              <>
                <Field
                  label="Kubeconfig file"
                  htmlFor="connection-kubeconfig-file"
                  hint="The YAML is stored as the encrypted credential. Existing credentials are never shown again."
                >
                  <Input
                    id="connection-kubeconfig-file"
                    type="file"
                    accept=".yaml,.yml,.conf,text/yaml,application/yaml"
                    onChange={(event) => void loadKubeconfig(event.target.files?.[0])}
                  />
                </Field>
                {kubeconfigName ? (
                  <p className="text-[13px] text-muted-foreground">Loaded {kubeconfigName}; save to store it.</p>
                ) : null}
                <Field
                  label="Or paste kubeconfig"
                  htmlFor="connection-credential"
                  hint={
                    storedCredential && !credential
                      ? "A kubeconfig is stored. Leave this empty to keep it, or paste a new one to replace it."
                      : "Paste a kubeconfig with a static token or client certificate. exec auth is refused."
                  }
                >
                  <Textarea
                    id="connection-credential"
                    className="min-h-28 font-mono text-base md:text-xs"
                    value={credential}
                    spellCheck={false}
                    placeholder={storedCredential ? "••••••••  (stored)" : undefined}
                    onChange={(event) => setCredential(event.target.value)}
                  />
                </Field>
              </>
            ) : (
              <Field
                label={isKubernetes ? "Service account token" : "Credential"}
                htmlFor="connection-credential"
                hint={
                  isKubernetes
                    ? "A token for the service account ORBIT uses. Stored encrypted; you will not see it again."
                    : connectorSlug === "s3"
                      ? "JSON: {\"accessKeyId\":\"…\",\"secretAccessKey\":\"…\",\"sessionToken\":\"…\"}. Stored encrypted; never shown again."
                      : connectorSlug === "exchange"
                        ? "JSON: {\"domain\":\"EXAMPLE\",\"username\":\"svc-orbit\",\"password\":\"…\"}. Basic auth over HTTPS; stored encrypted."
                    : editing
                      ? connection?.hasCredential
                        ? "A credential is stored. Leave this empty to keep it, or enter a new one to replace it."
                        : `No credential is stored yet. ${CREDENTIAL_HELP[connectorSlug] ?? "Enter one to add it."}`
                      : `${CREDENTIAL_HELP[connectorSlug] ?? "A token or bot token."} Stored encrypted; you will not see it again.`
                }
              >
                <Input
                  id="connection-credential"
                  type="password"
                  value={credential}
                  autoComplete="new-password"
                  placeholder={storedCredential ? "••••••••  (stored)" : undefined}
                  onChange={(event) => setCredential(event.target.value)}
                />
              </Field>
            )}
            {isKubernetes ? (
              <div className="grid gap-4 sm:grid-cols-2">
                <Field label="Authentication" htmlFor="connection-auth-mode">
                  <Select
                    id="connection-auth-mode"
                    value={kubernetesAuthMode}
                    onChange={(event) => setKubernetesConfig({ authMode: event.target.value })}
                  >
                    <option value="service_account">Service account</option>
                    <option value="kubeconfig">Kubeconfig</option>
                  </Select>
                </Field>
                {kubernetesAuthMode === "service_account" ? (
                  <Field label="API server" htmlFor="connection-api-server">
                    <Input
                      id="connection-api-server"
                      className="font-mono"
                      value={String(parsedConfig?.apiServer ?? "https://kubernetes.default.svc")}
                      onChange={(event) => setKubernetesConfig({ apiServer: event.target.value })}
                      spellCheck={false}
                    />
                  </Field>
                ) : (
                  <Field
                    label="Context"
                    htmlFor="connection-context"
                    optional
                    hint="Defaults to current-context in the kubeconfig."
                  >
                    <Input
                      id="connection-context"
                      value={String(parsedConfig?.context ?? "")}
                      onChange={(event) => setKubernetesConfig({ context: event.target.value })}
                      spellCheck={false}
                    />
                  </Field>
                )}
                <Field
                  label="Namespaces"
                  htmlFor="connection-namespaces"
                  error={showIssues ? listError("namespaces") : undefined}
                  hint="Comma-separated. Empty allows only the default namespace; * follows the kubeconfig/RBAC."
                >
                  <Input
                    id="connection-namespaces"
                    value={listValue("namespaces")}
                    placeholder="For example: orbit, monitoring"
                    onChange={(event) => setListField("namespaces", event.target.value)}
                  />
                </Field>
                <Field
                  label="Default namespace"
                  htmlFor="connection-default-namespace"
                  optional
                  hint="Used when a tool call omits its namespace."
                >
                  <Input
                    id="connection-default-namespace"
                    value={String(parsedConfig?.defaultNamespace ?? "")}
                    onChange={(event) => setKubernetesConfig({ defaultNamespace: event.target.value })}
                  />
                </Field>
                {kubernetesAuthMode === "service_account" ? (
                  <Field
                    label="CA certificate"
                    htmlFor="connection-ca-cert"
                    optional
                    hint="PEM certificate for a private API server."
                    className="sm:col-span-2"
                  >
                    <Textarea
                      id="connection-ca-cert"
                      className="min-h-24 font-mono text-base md:text-xs"
                      value={String(parsedConfig?.caCert ?? "")}
                      spellCheck={false}
                      onChange={(event) => setKubernetesConfig({ caCert: event.target.value })}
                    />
                  </Field>
                ) : null}
                <Callout tone="info" title="Allowed resources are derived from capabilities" className="sm:col-span-2">
                  ORBIT normally limits the connection to the Kubernetes resources implied by the
                  capabilities you allow below. Set <code>allowedResources</code> in Advanced config
                  only when you need a deliberate override.
                  <span className="mt-2 block">
                    Effective on save:{" "}
                    {effectiveResources.length ? (
                      <code className="break-words">{effectiveResources.join(", ")}</code>
                    ) : (
                      "none (every tool is refused)"
                    )}
                  </span>
                </Callout>
              </div>
            ) : null}
            {connectorSlug === "exchange" &&
            Array.isArray(parsedConfig?.allowedRecipients) &&
            (parsedConfig.allowedRecipients as unknown[]).some((value) => value === "*") ? (
              <Callout tone="warning" title="Any recipient allowed">
                This send binding can email any address. Sending still follows autonomy and approval
                rules, but use <code>*</code> only when the agent genuinely needs it.
              </Callout>
            ) : null}
            {schemaFields.length ? (
              <div className="grid gap-4 sm:grid-cols-2">
                {schemaFields.map(([key, property]) => (
                  <Field
                    key={key}
                    htmlFor={`connection-config-${key}`}
                    label={property.title || humanizeIdentifier(key)}
                    optional={!schema.required?.includes(key)}
                    error={showIssues && property.type === "array" ? listError(key) : undefined}
                    hint={
                      (property.type === "array"
                        ? `Separate entries with commas. ${property.description ?? ""}`
                        : property.description) ??
                      (key === "baseUrl" && connectorSlug === "github"
                        ? "The API address. Change it for GitHub Enterprise Server (https://github.example.com/api/v3) or a proxy."
                        : undefined)
                    }
                  >
                    {property.type === "boolean" ? (
                      <Select
                        id={`connection-config-${key}`}
                        value={schemaValue(key) || String(property.default ?? "false")}
                        onChange={(event) => setSchemaField(key, event.target.value)}
                      >
                        <option value="false">No</option>
                        <option value="true">Yes</option>
                      </Select>
                    ) : property.type === "array" ? (
                      <Input
                        id={`connection-config-${key}`}
                        value={listValue(key)}
                        spellCheck={false}
                        onChange={(event) => setListField(key, event.target.value)}
                      />
                    ) : (
                      <Input
                        id={`connection-config-${key}`}
                        type={
                          property.type === "integer" || property.type === "number"
                            ? "number"
                            : property.format === "password"
                              ? "password"
                              : "text"
                        }
                        value={schemaValue(key)}
                        placeholder={property.default !== undefined ? String(property.default) : undefined}
                        onChange={(event) => setSchemaField(key, event.target.value)}
                      />
                    )}
                  </Field>
                ))}
              </div>
            ) : null}
          </FormSection>

          <FormSection
            id="capabilities"
            active={active}
            go={go}
            description="What agents may do through this connection. An agent also needs the capability on its own list; its autonomy level and approvals decide the rest."
          >
            {sectionIssues("capabilities")}
            {capabilities.length ? (
              <div className="space-y-5">
                {EFFECT_GROUPS.map((group) => {
                  const delivery = deliverHint(capabilities, scopes);
                  const items = capabilities.filter((cap) => effectTone(cap.effect) === group.tone);
                  if (!items.length) return null;
                  const allOn = items.every((cap) => scopes.includes(cap.id));
                  return (
                    <fieldset key={group.tone} className="space-y-2">
                      <div className="flex flex-wrap items-baseline justify-between gap-2">
                        <legend className="text-sm font-medium">
                          {group.title}{" "}
                          <span className="tabular font-normal text-muted-foreground">
                            {items.filter((cap) => scopes.includes(cap.id)).length}/{items.length}
                          </span>
                        </legend>
                        <button
                          type="button"
                          onClick={() => items.forEach((cap) => toggleScope(cap.id, !allOn))}
                          className="rounded text-xs font-medium text-primary underline-offset-4 hover:underline"
                        >
                          {allOn ? "Clear" : "Allow all"}
                        </button>
                      </div>
                      <p className="text-[13px] text-muted-foreground">{group.hint}</p>
                      <div className="grid gap-2 sm:grid-cols-2">
                        {items.map((capability) => (
                          <CheckboxField
                            key={capability.id}
                            checked={scopes.includes(capability.id)}
                            onChange={(event) => toggleScope(capability.id, event.target.checked)}
                            title={capability.name}
                            description={
                              <span className="flex flex-wrap items-center gap-1.5">
                                <Badge variant={group.tone === "safe" ? "secondary" : "warning"}>{effectLabel(capability.effect)}</Badge>
                                <code className="font-mono text-xs">{capability.id}</code>
                              </span>
                            }
                          />
                        ))}
                      </div>
                      {items.some((cap) => cap.id === "repo.deliver") && delivery ? (
                        <p className={`text-[13px] ${delivery.missing ? "text-warning" : "text-muted-foreground"}`}>{delivery.text}</p>
                      ) : null}
                    </fieldset>
                  );
                })}
                {scopes.length === 0 ? (
                  noLimitYet ? (
                    <Callout tone="warning" title="No limit chosen">
                      Each agent can use everything on its own list through this connection. Choose what to allow to
                      set a limit; after that you can change it, not remove it.
                    </Callout>
                  ) : (
                    <Callout tone="warning" title="Nothing allowed yet">
                      Allow at least one capability to save this connection.
                    </Callout>
                  )
                ) : null}
                {connection ? <LimitedAgents connectionId={connection.id} allowed={scopes} names={capabilities} /> : null}
              </div>
            ) : (
              <p className="text-[13px] text-muted-foreground">This service has no capabilities to choose.</p>
            )}
          </FormSection>

          <FormSection id="advanced" active={active} go={go} description="The raw connector configuration. The fields above write into it; most connections never need this.">
            {sectionIssues("advanced")}
            <Field label="Config" htmlFor="connection-config-json" hint="A JSON object. Never put secrets here: use the credential." error={!parsedConfig ? "This is not a JSON object." : undefined}>
              <Textarea
                id="connection-config-json"
                className="min-h-40 font-mono text-base md:text-xs"
                spellCheck={false}
                value={configText}
                onChange={(event) => {
                  setConfigText(event.target.value);
                  setListText({});
                  setConfigError(null);
                }}
              />
            </Field>
          </FormSection>

          {/* Kept mounted while hidden so its pending edits are still saved with the connection. */}
          {access.available ? (
            <FormSection
              id="sharing"
              active={active}
              go={go}
              keepMounted
              description="Who can see this connection and use it for agents. Saved together with the connection."
            >
              <ResourceAccessFields
                ref={accessRef}
                resource="connections"
                resourceId={connection?.id}
                onDirtyChange={setAccessDirty}
              />
            </FormSection>
          ) : null}
        </div>
      </div>

      {/* Phones and tablets: Save stays within thumb reach. */}
      <div className="fixed inset-x-0 bottom-14 z-30 border-t bg-background/95 p-3 backdrop-blur lg:hidden">
        <div className="flex items-center justify-between gap-3">
          <Button asChild variant="ghost">
            <Link href={cancelHref}>Cancel</Link>
          </Button>
          <Button onClick={() => void submit()} loading={submitting} size="lg">
            {submitLabel}
          </Button>
        </div>
      </div>
    </div>
    </SectionOrderContext.Provider>
  );
}

/** Which agents get less than they ask for with this list, before it is saved. */
function LimitedAgents({
  connectionId,
  allowed,
  names,
}: {
  connectionId: string;
  allowed: string[];
  names: { id: string; name: string }[];
}) {
  const used = useConnectionUsage().usersOf(connectionId);
  const limited = limitedAgents(used.users, allowed);
  if (!limited.length) return null;
  return (
    <Callout tone="warning" title={limited.length === 1 ? "1 agent asks for more than this" : `${limited.length} agents ask for more than this`}>
      <ul className="space-y-1">
        {limited.map(({ user, refused }) => (
          <li key={user.id}>
            <span className="font-medium">{user.name}</span> cannot use:{" "}
            {refused.map((id) => names.find((item) => item.id === id)?.name ?? capabilityLabel(id)).join(", ")}
          </li>
        ))}
      </ul>
      {used.hidden ? <p className="mt-1">{used.hidden} more users of this connection are not shown to you.</p> : null}
    </Callout>
  );
}
