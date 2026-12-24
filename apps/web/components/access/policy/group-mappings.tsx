"use client";

import Link from "next/link";
import { useId, useMemo, useState, type ReactNode } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { errorMessage, type components } from "@orbit/api-client";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { CheckboxField } from "@/components/ui/checkbox";
import { useConfirm } from "@/components/ui/confirm";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Section } from "@/components/ui/section";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import {
  BUILTIN_ORG_ROLES,
  BUILTIN_ROLE_PERMISSIONS,
  DEFAULT_TEAM_ROLE,
  TEAM_ROLES,
  hasFullAuthority,
  hasPermission,
  orgRoleLabel,
  type TeamRole,
} from "@/lib/access";
import { listAccessTeams } from "@/lib/access-teams";
import { errorStatus, request, validationDetails } from "@/lib/http";
import { useLicense, useMe, useMeta } from "@/lib/queries";

import { DocLink } from "./doc-link";

type OidcSettings = components["schemas"]["OidcSettings"];

/** Same key as the Settings sign-in form, so a save here refreshes it (and the reverse). */
const oidcQueryKey = ["settings", "oidc"] as const;

const SIGN_IN_SETTINGS = "/settings/sign-in";

type RoleRow = { key: number; group: string; role: string };
type TeamRow = { key: number; group: string; team: string; role: TeamRole };

let nextKey = 0;
const newKey = () => ++nextKey;

function roleRowsOf(settings: OidcSettings): RoleRow[] {
  return Object.entries(settings.groupRoles ?? {}).map(([group, role]) => ({ key: newKey(), group, role }));
}

function teamRowsOf(settings: OidcSettings): TeamRow[] {
  return Object.entries(settings.teamGroups ?? {}).map(([group, value]) => {
    const [team, role] = value.split(":");
    const known = TEAM_ROLES.some((item) => item.value === role?.trim());
    return {
      key: newKey(),
      group,
      team: (team ?? "").trim(),
      role: known ? (role.trim() as TeamRole) : DEFAULT_TEAM_ROLE,
    };
  });
}

/** The stored values this page edits, as one key. */
function mappingsKey(settings: OidcSettings): string {
  const { groupRoles, teamGroups, roleClaim, syncRoles, requireMappedGroup, autoCreateTeams } = settings;
  return JSON.stringify([groupRoles, teamGroups, roleClaim, syncRoles, requireMappedGroup, autoCreateTeams]);
}

/** Stable comparison for the two mapping objects (key order does not matter). */
function sameMap(a: Record<string, string> | undefined, b: Record<string, string>) {
  const left = Object.entries(a ?? {}).sort(([x], [y]) => x.localeCompare(y));
  const right = Object.entries(b).sort(([x], [y]) => x.localeCompare(y));
  return JSON.stringify(left) === JSON.stringify(right);
}

/** Which sign-in mode the API runs in, from `/meta` (`auth.mode`: `oidc` or `dev`). */
function useSignInMode(): string | undefined {
  const meta = useMeta();
  return (meta.data?.auth as { mode?: string } | undefined)?.mode;
}

/**
 * IdP group → organization role and IdP group → access team mappings, plus the switches
 * that decide how they apply. Saves only these keys; the API merges them into the stored
 * sign-in settings, so the connection itself (Settings → Sign-in) is never touched.
 */
export function GroupMappings() {
  const me = useMe();
  const settings = useQuery({
    queryKey: oidcQueryKey,
    queryFn: () => request<OidcSettings>("/api/v1/settings/oidc"),
    enabled: hasPermission(me.data?.permissions, "settings:write"),
    retry: (count, error) => errorStatus(error) !== 403 && count < 2,
  });
  const mode = useSignInMode();
  const mayRead = me.data ? hasPermission(me.data.permissions, "settings:write") : undefined;

  return (
    <Section
      title="Sign-in group mappings"
      description={
        <>
          Turn the groups people have at your identity provider into an organization role and access team
          memberships when they sign in. <DocLink doc="guide/rbac#oidc-group-mapping" />
        </>
      }
    >
      {mayRead === false ? (
        <Callout tone="neutral" title="Only people who can change settings see the sign-in mappings">
          Ask an Owner to review or change how identity provider groups map to roles and access teams.
        </Callout>
      ) : settings.isError && !settings.data ? (
        <Callout
          tone="danger"
          title="Could not load the sign-in mappings"
          action={
            <Button variant="outline" size="sm" loading={settings.isFetching} onClick={() => void settings.refetch()}>
              Try again
            </Button>
          }
        >
          {errorMessage(settings.error)}
        </Callout>
      ) : !settings.data ? (
        <Card className="space-y-4 p-4 sm:p-5" aria-busy="true">
          <Skeleton className="h-12" />
          <Skeleton className="h-9" />
          <Skeleton className="h-9" />
          <Skeleton className="h-9 w-2/3" />
        </Card>
      ) : (
        <>
          <SignInStatus mode={mode} settings={settings.data} />
          {/* Fresh rows when the stored mappings change, not each time they are read: that would drop edits. */}
          <MappingsEditor key={mappingsKey(settings.data)} loaded={settings.data} mode={mode} />
        </>
      )}
    </Section>
  );
}

/** Whether these mappings are in use right now, and when a change takes effect. */
function SignInStatus({ mode, settings }: { mode: string | undefined; settings: OidcSettings }) {
  const link = (
    <Button asChild variant="outline" size="sm">
      <Link href={SIGN_IN_SETTINGS}>Sign-in settings</Link>
    </Button>
  );
  if (mode === undefined) return null;
  if (mode !== "oidc") {
    return (
      <Callout tone="neutral" title="Not in use: this installation does not sign people in with OIDC" action={link}>
        Mappings apply only when someone signs in through your identity provider. You can prepare them now;
        they start working once OIDC sign-in is set up and the API restarts.
      </Callout>
    );
  }
  if (!settings.issuer?.trim()) {
    return (
      <Callout tone="warning" title="Not in use: OIDC is configured by the API's environment" action={link}>
        Mappings saved here apply only when the identity provider connection is also saved under Settings →
        Sign-in. Until then the API uses ORBIT_OIDC_GROUP_ROLES and ORBIT_OIDC_TEAM_GROUPS.
      </Callout>
    );
  }
  return (
    <Callout tone="info" title="OIDC sign-in is active" action={link}>
      Mappings apply each time someone signs in with OIDC. Saved changes take effect after the API restarts.
    </Callout>
  );
}

function MappingsEditor({ loaded, mode }: { loaded: OidcSettings; mode: string | undefined }) {
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const me = useMe();
  const license = useLicense();
  const teams = useQuery({ queryKey: ["access-teams"], queryFn: listAccessTeams });
  const id = useId();

  const [roleRows, setRoleRows] = useState<RoleRow[]>(() => roleRowsOf(loaded));
  const [teamRows, setTeamRows] = useState<TeamRow[]>(() => teamRowsOf(loaded));
  const [roleClaim, setRoleClaim] = useState(loaded.roleClaim ?? "");
  const [syncRoles, setSyncRoles] = useState(Boolean(loaded.syncRoles));
  const [requireMappedGroup, setRequireMappedGroup] = useState(Boolean(loaded.requireMappedGroup));
  const [autoCreateTeams, setAutoCreateTeams] = useState(Boolean(loaded.autoCreateTeams));
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [saveError, setSaveError] = useState<string | null>(null);

  const held = me.data?.permissions;
  // Role claim, team mappings and the switches decide whom ORBIT trusts at sign-in; the
  // API lets only someone with every permission (an Owner) change them.
  const trusted = me.data ? hasFullAuthority(held) : true;
  const teamsLicensed = !license.isSuccess || license.data.license.features.includes("teams");
  const teamSlugs = useMemo(() => new Set((teams.data ?? []).map((team) => team.slug)), [teams.data]);

  const groupRoles = Object.fromEntries(roleRows.map((row) => [row.group.trim(), row.role]));
  const teamGroups = Object.fromEntries(teamRows.map((row) => [row.group.trim(), `${row.team.trim()}:${row.role}`]));

  // Only changed keys are sent: an unchanged trust field must not trip the Owner check,
  // and keys this page does not show are never sent at all.
  const patch: Partial<OidcSettings> = {};
  if (!sameMap(loaded.groupRoles, groupRoles)) patch.groupRoles = groupRoles;
  if (!sameMap(loaded.teamGroups, teamGroups)) patch.teamGroups = teamGroups;
  if ((loaded.roleClaim ?? "").trim() !== roleClaim.trim()) patch.roleClaim = roleClaim.trim();
  if (Boolean(loaded.syncRoles) !== syncRoles) patch.syncRoles = syncRoles;
  if (Boolean(loaded.requireMappedGroup) !== requireMappedGroup) patch.requireMappedGroup = requireMappedGroup;
  if (Boolean(loaded.autoCreateTeams) !== autoCreateTeams) patch.autoCreateTeams = autoCreateTeams;
  const dirty = Object.keys(patch).length > 0;

  const save = useMutation({
    mutationFn: (body: Partial<OidcSettings>) =>
      request<OidcSettings>("/api/v1/settings/oidc", { method: "PUT", body: JSON.stringify({ settings: body }) }),
    onSuccess: (saved) => {
      queryClient.setQueryData(oidcQueryKey, saved);
      reset(saved);
      toast.success(
        mode === "oidc" ? "Group mappings saved. They apply after the API restarts." : "Group mappings saved",
      );
    },
    onError: (error) => {
      const fieldErrors: Record<string, string> = {};
      for (const detail of validationDetails(error)) {
        const match = /^settings\.(groupRoles|teamGroups)\.(.+)$/.exec(detail.path);
        if (match) fieldErrors[`${match[1]}:${match[2]}`] = detail.message;
      }
      setErrors(fieldErrors);
      setSaveError(
        errorStatus(error) === 403
          ? `${errorMessage(error)}. Ask an Owner to make this change.`
          : errorMessage(error),
      );
    },
  });

  /** Client checks: every row has a group, no group twice per table, team rows name a team. */
  function validate(): Record<string, string> {
    const found: Record<string, string> = {};
    const check = <T extends { key: number; group: string }>(rows: T[], table: string) => {
      const seen = new Set<string>();
      for (const row of rows) {
        const group = row.group.trim();
        if (!group) found[`${table}#${row.key}`] = "Enter the group name.";
        else if (seen.has(group)) found[`${table}#${row.key}`] = "This group is already mapped above.";
        seen.add(group);
      }
    };
    check(roleRows, "groupRoles");
    check(teamRows, "teamGroups");
    for (const row of teamRows) {
      if (!row.team.trim() && !found[`teamGroups#${row.key}`]) found[`teamGroups#${row.key}`] = "Choose an access team.";
    }
    return found;
  }

  async function submit() {
    setSaveError(null);
    const found = validate();
    setErrors(found);
    if (Object.keys(found).length) return;
    if (requireMappedGroup && roleRows.length === 0 && teamRows.length === 0) {
      const ok = await confirm({
        title: "Refuse everyone without a mapped group?",
        description:
          "Both tables are empty, so after the API restarts nobody can sign in with OIDC unless the API's environment maps their group. Owners signing in with OIDC are refused too.",
        confirmLabel: "Save anyway",
        destructive: true,
      });
      if (!ok) return;
    }
    save.mutate(patch);
  }

  /** Show what is stored: on Discard, and after a save. */
  function reset(stored: OidcSettings) {
    setRoleRows(roleRowsOf(stored));
    setTeamRows(teamRowsOf(stored));
    setRoleClaim(stored.roleClaim ?? "");
    setSyncRoles(Boolean(stored.syncRoles));
    setRequireMappedGroup(Boolean(stored.requireMappedGroup));
    setAutoCreateTeams(Boolean(stored.autoCreateTeams));
    setErrors({});
    setSaveError(null);
  }

  const rowError = (table: "groupRoles" | "teamGroups", row: { key: number; group: string }) =>
    errors[`${table}#${row.key}`] ?? errors[`${table}:${row.group.trim()}`];

  // The API refuses to map a group to a role with permissions the saver does not hold.
  const roleAllowed = (role: string) => {
    const granted = BUILTIN_ROLE_PERMISSIONS[role as (typeof BUILTIN_ORG_ROLES)[number]];
    return Boolean(granted) && (!held || granted.every((p) => hasPermission(held, p)));
  };

  return (
    <form
      noValidate
      className="space-y-6"
      onSubmit={(event) => {
        event.preventDefault();
        void submit();
      }}
    >
      {/* Group → organization role */}
      <MappingTable
        title="Groups to organization roles"
        hint="People in a listed group get its role; someone in several gets the most powerful one. Only built-in roles can be mapped. Without a match, people get the default role from Sign-in settings."
        emptyText="No groups mapped to roles. If the API's environment maps any, those apply."
        columns="sm:grid-cols-[minmax(0,1fr)_11rem_2.5rem]"
        headers={["Identity provider group", "Organization role"]}
        rows={roleRows}
        addLabel="Add role mapping"
        onAdd={() => setRoleRows((rows) => [...rows, { key: newKey(), group: "", role: "viewer" }])}
        renderRow={(row, index) => (
          <>
            <Input
              aria-label={`Group, role mapping ${index + 1}`}
              className="font-mono"
              value={row.group}
              placeholder="For example: orbit-operators"
              onChange={(event) =>
                setRoleRows((rows) => rows.map((item) => (item.key === row.key ? { ...item, group: event.target.value } : item)))
              }
            />
            <Select
              aria-label={`Organization role, role mapping ${index + 1}`}
              value={row.role}
              onChange={(event) =>
                setRoleRows((rows) => rows.map((item) => (item.key === row.key ? { ...item, role: event.target.value } : item)))
              }
            >
              {[...new Set<string>([...BUILTIN_ORG_ROLES, row.role])].map((role) => (
                <option
                  key={role}
                  value={role}
                  disabled={role !== row.role && !roleAllowed(role)}
                >
                  {orgRoleLabel(role)}
                </option>
              ))}
            </Select>
            <RemoveButton
              label={`Remove role mapping ${index + 1}`}
              onClick={() => setRoleRows((rows) => rows.filter((item) => item.key !== row.key))}
            />
          </>
        )}
        rowError={(row) => rowError("groupRoles", row)}
      />

      {/* Group → access team */}
      <MappingTable
        title="Groups to access teams"
        hint={
          <>
            People in a listed group become members of the access team with at least that team role; removing
            them from the group does not remove them from the team.
            {!trusted ? " Only an Owner can change these." : ""}
            {!teamsLicensed ? " Access teams are not in this license, so these mappings are skipped." : ""}
          </>
        }
        emptyText="No groups mapped to access teams. If the API's environment maps any, those apply."
        columns="sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_9.5rem_2.5rem]"
        headers={["Identity provider group", "Access team", "Team role"]}
        rows={teamRows}
        disabled={!trusted}
        addLabel="Add access team mapping"
        onAdd={() => setTeamRows((rows) => [...rows, { key: newKey(), group: "", team: "", role: DEFAULT_TEAM_ROLE }])}
        renderRow={(row, index) => {
          const unknownTeam = row.team.trim() && teams.isSuccess && !teamSlugs.has(row.team.trim());
          return (
            <>
              <Input
                aria-label={`Group, access team mapping ${index + 1}`}
                className="font-mono"
                value={row.group}
                placeholder="For example: platform-engineers"
                disabled={!trusted}
                onChange={(event) =>
                  setTeamRows((rows) => rows.map((item) => (item.key === row.key ? { ...item, group: event.target.value } : item)))
                }
              />
              <div className="min-w-0">
                <Input
                  aria-label={`Access team slug, access team mapping ${index + 1}`}
                  className="font-mono"
                  list={`${id}-teams`}
                  value={row.team}
                  placeholder="access team slug"
                  disabled={!trusted}
                  onChange={(event) =>
                    setTeamRows((rows) => rows.map((item) => (item.key === row.key ? { ...item, team: event.target.value } : item)))
                  }
                />
                {unknownTeam ? (
                  <p className="mt-1 text-xs text-muted-foreground">
                    {autoCreateTeams ? "No such access team yet; created at first sign-in." : "No such access team; this mapping is skipped."}
                  </p>
                ) : null}
              </div>
              <Select
                aria-label={`Team role, access team mapping ${index + 1}`}
                value={row.role}
                disabled={!trusted}
                onChange={(event) =>
                  setTeamRows((rows) =>
                    rows.map((item) => (item.key === row.key ? { ...item, role: event.target.value as TeamRole } : item)),
                  )
                }
              >
                {TEAM_ROLES.map((role) => (
                  <option key={role.value} value={role.value}>
                    {role.label}
                  </option>
                ))}
              </Select>
              <RemoveButton
                label={`Remove access team mapping ${index + 1}`}
                disabled={!trusted}
                onClick={() => setTeamRows((rows) => rows.filter((item) => item.key !== row.key))}
              />
            </>
          );
        }}
        rowError={(row) => rowError("teamGroups", row)}
      />
      <datalist id={`${id}-teams`}>
        {(teams.data ?? []).map((team) => (
          <option key={team.id} value={team.slug}>
            {team.name}
          </option>
        ))}
      </datalist>

      <div className="space-y-3">
        <h3 className="text-sm font-semibold">How mappings apply</h3>
        {!trusted ? (
          <p className="text-[13px] text-muted-foreground">
            These decide whom ORBIT trusts at sign-in, so only an Owner can change them.
          </p>
        ) : null}
        <Field
          label="Groups claim"
          hint={'The token claim that lists a person\'s groups. Leave empty for "groups".'}
          className="max-w-sm"
        >
          <Input
            className="font-mono"
            value={roleClaim}
            placeholder="For example: groups"
            disabled={!trusted}
            onChange={(event) => setRoleClaim(event.target.value)}
          />
        </Field>
        <div className="grid gap-2 lg:grid-cols-3">
          <CheckboxField
            title="Update roles at every sign-in"
            description="Someone whose group maps to a role gets that role each time they sign in, even if it was changed here. People without a mapped group keep their role."
            checked={syncRoles}
            disabled={!trusted}
            onChange={(event) => setSyncRoles(event.target.checked)}
          />
          <CheckboxField
            title="Refuse people without a mapped group"
            description="Anyone whose groups match no row in either table is refused, including people already signed in."
            checked={requireMappedGroup}
            disabled={!trusted}
            onChange={(event) => setRequireMappedGroup(event.target.checked)}
          />
          <CheckboxField
            title="Create missing access teams"
            description="A team mapping that names an access team that does not exist creates it at sign-in, named after the group."
            checked={autoCreateTeams}
            disabled={!trusted}
            onChange={(event) => setAutoCreateTeams(event.target.checked)}
          />
        </div>
      </div>

      {saveError ? (
        <Callout tone="danger" title="The mappings were not saved">
          {saveError}
        </Callout>
      ) : null}

      <div className="flex flex-wrap items-center gap-2">
        <Button type="submit" loading={save.isPending} disabled={!dirty}>
          Save mappings
        </Button>
        {dirty ? (
          <Button type="button" variant="ghost" onClick={() => reset(loaded)} disabled={save.isPending}>
            Discard changes
          </Button>
        ) : (
          <p className="text-[13px] text-muted-foreground">No unsaved changes.</p>
        )}
      </div>
    </form>
  );
}

function RemoveButton({ label, onClick, disabled }: { label: string; onClick: () => void; disabled?: boolean }) {
  return (
    <Button
      type="button"
      variant="ghost"
      size="icon"
      aria-label={label}
      title={label}
      disabled={disabled}
      className="col-start-2 row-start-1 justify-self-end text-muted-foreground hover:text-destructive sm:col-start-auto sm:row-start-auto"
      onClick={onClick}
    >
      <Trash2 />
    </Button>
  );
}

/**
 * One mapping table: column headings from `sm` up, stacked fields on phones, an add
 * button under the rows and an error line under the row it belongs to.
 */
function MappingTable<T extends { key: number; group: string }>({
  title,
  hint,
  emptyText,
  columns,
  headers,
  rows,
  renderRow,
  rowError,
  onAdd,
  addLabel,
  disabled,
}: {
  title: string;
  hint: ReactNode;
  emptyText: string;
  columns: string;
  headers: string[];
  rows: T[];
  renderRow: (row: T, index: number) => ReactNode;
  rowError: (row: T) => string | undefined;
  onAdd: () => void;
  addLabel: string;
  disabled?: boolean;
}) {
  return (
    <div className="space-y-2">
      <div>
        <h3 className="text-sm font-semibold">{title}</h3>
        <p className="mt-0.5 max-w-[68ch] text-[13px] text-muted-foreground">{hint}</p>
      </div>
      <Card className="overflow-hidden">
        {rows.length ? (
          <>
            <div
              className={`hidden gap-2 border-b bg-subtle px-3 py-2 text-xs font-medium text-muted-foreground sm:grid ${columns}`}
              aria-hidden
            >
              {headers.map((header) => (
                <span key={header}>{header}</span>
              ))}
            </div>
            <ul>
              {rows.map((row, index) => {
                const error = rowError(row);
                return (
                  <li key={row.key} className="border-b px-3 py-2.5 last:border-b-0">
                    <div
                      className={`grid grid-cols-[minmax(0,1fr)_2.5rem] items-start gap-2 ${columns} [&>*:not(:first-child):not(:last-child)]:col-span-2 sm:[&>*:not(:first-child):not(:last-child)]:col-span-1`}
                    >
                      {renderRow(row, index)}
                    </div>
                    {error ? (
                      <p role="alert" className="mt-1.5 text-xs text-destructive">
                        {error}
                      </p>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          </>
        ) : (
          <p className="px-3 py-3 text-[13px] text-muted-foreground">{emptyText}</p>
        )}
        <div className="border-t bg-subtle/50 px-2 py-1.5">
          <Button type="button" variant="ghost" size="sm" onClick={onAdd} disabled={disabled}>
            <Plus /> {addLabel}
          </Button>
        </div>
      </Card>
    </div>
  );
}
