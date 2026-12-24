"use client";

import { useState } from "react";
import Link from "next/link";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { RotateCw } from "lucide-react";
import { toast } from "sonner";

import { LearnMore } from "@/components/settings/shared";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { CheckboxField } from "@/components/ui/checkbox";
import { Disclosure } from "@/components/ui/disclosure";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Section } from "@/components/ui/section";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { ACCESS_ROUTES, BUILTIN_ORG_ROLES, orgRoleLabel } from "@/lib/access";
import { api } from "@/lib/api";
import { unwrap, useMeta } from "@/lib/queries";
import { errorMessage, type components } from "@orbit/api-client";

type OidcSettings = components["schemas"]["OidcSettings"];

const oidcQueryKey = ["settings", "oidc"] as const;

/** First sign-in must never hand out ownership. */
const SSO_DEFAULT_ROLES = BUILTIN_ORG_ROLES.filter((role) => role !== "owner");

/** The sign-in mode the running API uses, from `GET /meta`. */
export function useSignInMode(): { mode: string | null; loading: boolean } {
  const meta = useMeta();
  const mode = (meta.data?.auth as { mode?: string } | undefined)?.mode;
  return { mode: mode ? String(mode) : null, loading: meta.isLoading };
}

export function signInModeLabel(mode: string | null): string {
  if (mode === "oidc") return "Single sign-on (OIDC)";
  if (mode === "dev") return "Development sign-in";
  return mode ?? "Unknown";
}

/**
 * OpenID Connect settings. The API reads them once, at startup, and only when it runs in
 * OIDC mode (`apply_stored_oidc`), so the tab leads with whether they are live and, after a
 * save, keeps saying that a restart is needed. `savedAt` lives on the page so the note
 * survives switching tabs.
 */
export function SignInTab({
  savedAt,
  onSaved,
}: {
  savedAt: Date | null;
  onSaved: (at: Date) => void;
}) {
  const { mode, loading } = useSignInMode();
  const oidcActive = mode === "oidc";

  return (
    <div className="space-y-6">
      <Section
        title="Sign-in status"
        description={
          <>
            How people sign in to this installation right now. <LearnMore doc="development/oidc" />
          </>
        }
      >
        <Card className="space-y-3 p-4">
          <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
            <p className="text-sm text-muted-foreground">Current sign-in</p>
            {loading ? (
              <Skeleton className="h-5 w-40" />
            ) : (
              <Badge variant={oidcActive ? "success" : "warning"}>{signInModeLabel(mode)}</Badge>
            )}
          </div>
          {!loading && !oidcActive ? (
            <p className="text-[13px] text-muted-foreground">
              These settings are saved but inactive until OIDC sign-in is enabled. Set{" "}
              <code className="font-mono text-xs">ORBIT_AUTH_MODE=oidc</code> for the API, then
              restart it.
            </p>
          ) : null}
        </Card>
        {savedAt ? (
          <Callout tone="warning" icon={<RotateCw />} title="Saved — restart the API to apply">
            {oidcActive
              ? "The running API still uses the previous settings. They take effect the next time the API starts."
              : "Nothing changes yet: the settings apply when the API starts in OIDC mode."}
          </Callout>
        ) : null}
      </Section>

      <Section
        title="OpenID Connect"
        description="Let people sign in with your identity provider, such as Keycloak, Dex or Okta. Leave the issuer empty to keep the environment's settings."
      >
        <Card className="p-4 sm:p-5">
          <OidcSettingsForm onSaved={onSaved} />
        </Card>
        <p className="text-[13px] text-muted-foreground">
          Which groups at your provider get which role or access team is set in{" "}
          <Link
            href={ACCESS_ROUTES.policy}
            className="font-medium text-primary underline-offset-4 hover:underline"
          >
            Access → Policy
          </Link>
          .
        </p>
      </Section>
    </div>
  );
}

function OidcSettingsForm({ onSaved }: { onSaved: (at: Date) => void }) {
  const settings = useQuery({
    queryKey: oidcQueryKey,
    queryFn: async () => unwrap(await api.GET("/api/v1/settings/oidc")),
  });

  // Only without data: a later read that fails must not take a half-filled form away.
  if (settings.isError && !settings.data) {
    return (
      <Callout tone="danger" title="Could not load the sign-in settings">
        <p>{errorMessage(settings.error)}</p>
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="mt-3"
          loading={settings.isFetching}
          onClick={() => void settings.refetch()}
        >
          Try again
        </Button>
      </Callout>
    );
  }
  if (!settings.data) {
    return (
      <div className="space-y-4" aria-busy="true">
        <Skeleton className="h-9" />
        <Skeleton className="h-9" />
        <Skeleton className="h-9" />
      </div>
    );
  }
  return <OidcSettingsEditor loaded={settings.data} onSaved={onSaved} />;
}

function OidcSettingsEditor({
  loaded,
  onSaved,
}: {
  loaded: OidcSettings;
  onSaved: (at: Date) => void;
}) {
  const queryClient = useQueryClient();
  const [issuer, setIssuer] = useState(loaded.issuer ?? "");
  const [clientId, setClientId] = useState(loaded.clientId ?? "");
  const [redirectUri, setRedirectUri] = useState(loaded.redirectUri ?? "");
  const [scopes, setScopes] = useState(loaded.scopes || "openid profile email");
  const [audience, setAudience] = useState(loaded.audience ?? "");
  const [jwksUrl, setJwksUrl] = useState(loaded.jwksUrl ?? "");
  const [autoProvision, setAutoProvision] = useState(loaded.autoProvision ?? true);
  const [defaultRole, setDefaultRole] = useState(loaded.defaultRole || "viewer");
  const [emailClaim, setEmailClaim] = useState(loaded.emailClaim || "email");
  const [issuerError, setIssuerError] = useState<string | null>(null);

  const saveSettings = useMutation({
    mutationFn: async (edited: Partial<OidcSettings>) =>
      // Send the whole loaded object with the edits on top, so fields this form does not
      // render (role claim, group/team mappings, sync) are never reset by a save.
      unwrap(await api.PUT("/api/v1/settings/oidc", { body: { settings: { ...loaded, ...edited } } })),
    onSuccess: (saved) => {
      queryClient.setQueryData(oidcQueryKey, saved);
      onSaved(new Date());
      toast.success("Sign-in settings saved");
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  function save() {
    // These values take effect on the next restart; a typo here locks people out.
    if (issuer.trim() && !/^https?:\/\/\S+$/.test(issuer.trim())) {
      setIssuerError("Enter a full URL, for example https://accounts.example.com");
      document.getElementById("oidc-issuer")?.focus();
      return;
    }
    saveSettings.mutate({
      issuer,
      clientId,
      redirectUri,
      scopes,
      audience,
      jwksUrl,
      autoProvision,
      defaultRole,
      emailClaim,
      // `requireMappedGroup` and the other unrendered fields ride along from the loaded
      // object (see saveSettings); they are edited in Access → Policy.
    });
  }

  return (
    <form
      className="space-y-5"
      noValidate
      onSubmit={(event) => {
        event.preventDefault();
        save();
      }}
    >
      <Field
        label="Issuer URL"
        htmlFor="oidc-issuer"
        hint="The address of your identity provider."
        error={issuerError ?? undefined}
      >
        <Input
          id="oidc-issuer"
          className="font-mono"
          value={issuer}
          onChange={(e) => {
            setIssuer(e.target.value);
            if (issuerError) setIssuerError(null);
          }}
          placeholder="For example: https://accounts.example.com"
        />
      </Field>
      <div className="grid gap-4 sm:grid-cols-2">
        <Field label="Client ID" htmlFor="oidc-client-id">
          <Input
            id="oidc-client-id"
            className="font-mono"
            value={clientId}
            onChange={(e) => setClientId(e.target.value)}
            placeholder="For example: orbit-web"
          />
        </Field>
        <Field label="Redirect URI" htmlFor="oidc-redirect" hint="Register this exact address with your provider.">
          <Input
            id="oidc-redirect"
            className="font-mono"
            value={redirectUri}
            onChange={(e) => setRedirectUri(e.target.value)}
            placeholder="For example: http://localhost:3000/auth/callback"
          />
        </Field>
        <Field label="Default role" htmlFor="oidc-role" hint="Role given to people who sign in for the first time.">
          <Select id="oidc-role" value={defaultRole} onChange={(e) => setDefaultRole(e.target.value)}>
            {/* A fixed order, and never Owner. A stored value outside the list is kept at
                the end (disabled if it is Owner) so the select is truthful. */}
            {[...new Set<string>([...SSO_DEFAULT_ROLES, defaultRole])].filter(Boolean).map((role) => (
              <option key={role} value={role} disabled={role === "owner"}>
                {orgRoleLabel(role)}
              </option>
            ))}
          </Select>
        </Field>
      </div>

      <CheckboxField
        title="Create users on first sign-in"
        description="A local user is created the first time someone signs in through your provider."
        checked={autoProvision}
        onChange={(e) => setAutoProvision(e.target.checked)}
      />

      <Disclosure title="Advanced settings" summary="Scopes, audience, JWKS URL and identity claim">
        <div className="grid gap-4 sm:grid-cols-2">
          <Field label="Scopes" htmlFor="oidc-scopes">
            <Input
              id="oidc-scopes"
              className="font-mono"
              value={scopes}
              onChange={(e) => setScopes(e.target.value)}
              placeholder="For example: openid profile email"
            />
          </Field>
          <Field label="Audience" htmlFor="oidc-audience">
            <Input
              id="oidc-audience"
              className="font-mono"
              value={audience}
              onChange={(e) => setAudience(e.target.value)}
              placeholder="For example: orbit-api"
            />
          </Field>
          <Field label="JWKS URL" htmlFor="oidc-jwks" className="sm:col-span-2">
            <Input
              id="oidc-jwks"
              className="font-mono"
              value={jwksUrl}
              onChange={(e) => setJwksUrl(e.target.value)}
              placeholder="For example: https://accounts.example.com/.well-known/jwks.json"
            />
          </Field>
          <Field
            label="Identity claim"
            htmlFor="oidc-claim"
            hint="Use name when several accounts at your provider share one email address."
            className="sm:col-span-2"
          >
            <Input
              id="oidc-claim"
              className="font-mono"
              value={emailClaim}
              onChange={(e) => setEmailClaim(e.target.value)}
              placeholder="email or name"
            />
          </Field>
        </div>
      </Disclosure>

      <div>
        <Button type="submit" loading={saveSettings.isPending}>
          Save sign-in settings
        </Button>
      </div>
    </form>
  );
}
