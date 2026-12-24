"use client";

import { useState, type FormEvent } from "react";
import { useRouter } from "next/navigation";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Plus, X } from "lucide-react";
import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Select } from "@/components/ui/select";
import {
  ACCESS_ROUTES,
  BUILTIN_ORG_ROLES,
  DEFAULT_TEAM_ROLE,
  ORG_ROLE_HINTS,
  TEAM_ROLES,
  isDefaultTeam,
  orgRoleLabel,
} from "@/lib/access";
import { api } from "@/lib/api";
import { errorStatus, validationDetails } from "@/lib/http";
import { unwrap } from "@/lib/queries";

import {
  PEOPLE_KEYS,
  canGrantRole,
  personName,
  useAccessTeams,
  useCustomRoles,
  usePeoplePermissions,
  useSignInMode,
  useTeamsLicensed,
} from "./data";

type TeamRow = { key: number; teamId: string; role: string };

/**
 * What happens for the new person. Adding someone only creates the account
 * (`create_user` in `account.rs` sends nothing). With single sign-on their first sign-in
 * links to it by verified email. With development sign-in every request is the one
 * built-in user, so nobody else can sign in.
 */
function whatHappensNext(signInMode: string | undefined): { before: string; after: string } {
  if (signInMode === "oidc") {
    return {
      before:
        "No email is sent, so tell them yourself. They sign in with single sign-on using this email, which your identity provider must confirm, and get this role unless a sign-in group mapping sets another. They hold a seat from now on.",
      after: "No email was sent. Tell them to sign in with single sign-on using this email.",
    };
  }
  if (signInMode === "dev") {
    return {
      before:
        "No email is sent. This installation uses development sign-in, where everyone works as the same built-in user, so this person cannot sign in as themselves until single sign-on is set up. They hold a seat straight away.",
      after: "No email was sent. They cannot sign in as themselves until single sign-on is set up.",
    };
  }
  return { before: "No email is sent. They hold a seat straight away.", after: "No email was sent." };
}
type Errors = Record<string, string>;

/** Map the server's answer onto the field it is about; whatever is left goes in a callout. */
function errorsFrom(error: unknown): { fields: Errors; general: string | null } {
  const fields: Errors = {};
  for (const detail of validationDetails(error)) {
    if (!fields[detail.path]) fields[detail.path] = detail.message;
  }
  const status = errorStatus(error);
  if (Object.keys(fields).length) return { fields, general: null };
  if (status === 409) {
    return { fields: { email: "Someone with this email is already in the organization." }, general: null };
  }
  if (status === 403) return { fields: { role: errorMessage(error) }, general: null };
  return { fields, general: errorMessage(error) };
}

export function AddPersonDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const { myRole, permissions } = usePeoplePermissions();
  const roles = useCustomRoles(open);
  const { licensed: teamsLicensed } = useTeamsLicensed();
  const teams = useAccessTeams(open && teamsLicensed);
  const whatNext = whatHappensNext(useSignInMode());
  const [email, setEmail] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [role, setRole] = useState("viewer");
  const [teamRows, setTeamRows] = useState<TeamRow[]>([]);
  const [nextKey, setNextKey] = useState(1);
  const [errors, setErrors] = useState<Errors>({});
  const [general, setGeneral] = useState<string | null>(null);

  const customRoles = roles.data ?? [];
  const roleOptions = [...BUILTIN_ORG_ROLES, ...customRoles.map((item) => item.name)];
  const pickableTeams = (teams.data ?? []).filter((team) => !isDefaultTeam(team));

  function reset() {
    setEmail("");
    setDisplayName("");
    setRole("viewer");
    setTeamRows([]);
    setErrors({});
    setGeneral(null);
  }

  const create = useMutation({
    mutationFn: async () =>
      unwrap(
        await api.POST("/api/v1/users", {
          body: {
            email: email.trim(),
            displayName: displayName.trim() || null,
            role,
            teams: teamRows
              .filter((row) => row.teamId)
              .map((row) => ({ teamId: row.teamId, role: row.role })),
          },
        }),
      ),
    onSuccess: (person) => {
      void queryClient.invalidateQueries({ queryKey: PEOPLE_KEYS.users });
      void queryClient.invalidateQueries({ queryKey: PEOPLE_KEYS.memberships });
      void queryClient.invalidateQueries({ queryKey: PEOPLE_KEYS.license });
      toast.success(`Added ${personName(person)}`, {
        description: whatNext.after,
        action: { label: "Open", onClick: () => router.push(ACCESS_ROUTES.person(person.id)) },
      });
      reset();
      onOpenChange(false);
    },
    onError: (error) => {
      const mapped = errorsFrom(error);
      setErrors(mapped.fields);
      setGeneral(mapped.general);
      const first = Object.keys(mapped.fields)[0];
      if (first === "email") document.getElementById("person-email")?.focus();
    },
  });

  function submit(event: FormEvent) {
    event.preventDefault();
    if (!email.trim()) {
      setErrors({ email: "Enter the email address they sign in with." });
      document.getElementById("person-email")?.focus();
      return;
    }
    // Rows left on "Choose an access team" are dropped, so server error paths (teams[0])
    // still point at the rows on screen.
    setTeamRows((rows) => rows.filter((row) => row.teamId));
    setErrors({});
    setGeneral(null);
    create.mutate();
  }

  function updateRow(key: number, patch: Partial<TeamRow>) {
    setTeamRows((rows) => rows.map((row) => (row.key === key ? { ...row, ...patch } : row)));
  }

  const usedTeams = new Set(teamRows.map((row) => row.teamId));

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) reset();
        onOpenChange(next);
      }}
    >
      <DialogContent>
        <form onSubmit={submit} className="grid gap-4" noValidate>
          <DialogHeader>
            <DialogTitle>Add person</DialogTitle>
            <DialogDescription>
              {whatNext.before}
            </DialogDescription>
          </DialogHeader>

          <Field label="Email" error={errors.email}>
            <Input
              id="person-email"
              type="email"
              autoComplete="off"
              value={email}
              onChange={(event) => setEmail(event.target.value)}
              placeholder="For example: name@company.com"
            />
          </Field>
          <Field
            label="Display name"
            optional
            error={errors.displayName}
            hint="Shown until they sign in; their identity provider may replace it."
          >
            <Input value={displayName} onChange={(event) => setDisplayName(event.target.value)} />
          </Field>
          <Field label="Organization role" error={errors.role} hint={ORG_ROLE_HINTS[role]}>
            <Select value={role} onChange={(event) => setRole(event.target.value)}>
              {roleOptions.map((option) => (
                <option
                  key={option}
                  value={option}
                  disabled={!canGrantRole(option, { myRole, permissions, customRoles })}
                >
                  {orgRoleLabel(option)}
                </option>
              ))}
            </Select>
          </Field>

          {teamsLicensed ? (
            <fieldset className="space-y-2">
              <legend className="text-sm font-medium">Access teams</legend>
              <p className="text-[13px] text-muted-foreground">
                Everyone joins the Default access team. Add others they should work in.
              </p>
              {teamRows.map((row, index) => (
                <div key={row.key} className="space-y-1">
                  <div className="grid grid-cols-[minmax(0,1fr)_auto] gap-2 sm:grid-cols-[minmax(0,1fr)_9.5rem_auto]">
                    <Select
                      aria-label={`Access team ${index + 1}`}
                      value={row.teamId}
                      onChange={(event) => updateRow(row.key, { teamId: event.target.value })}
                      aria-invalid={errors[`teams[${index}].teamId`] ? true : undefined}
                    >
                      <option value="">Choose an access team</option>
                      {pickableTeams.map((team) => (
                        <option
                          key={team.id}
                          value={team.id}
                          disabled={team.id !== row.teamId && usedTeams.has(team.id)}
                        >
                          {team.name}
                        </option>
                      ))}
                    </Select>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      className="sm:order-last"
                      aria-label={`Remove access team ${index + 1}`}
                      onClick={() => setTeamRows((rows) => rows.filter((item) => item.key !== row.key))}
                    >
                      <X />
                    </Button>
                    <Select
                      aria-label={`Team role in access team ${index + 1}`}
                      className="col-span-2 sm:col-span-1"
                      value={row.role}
                      onChange={(event) => updateRow(row.key, { role: event.target.value })}
                      aria-invalid={errors[`teams[${index}].role`] ? true : undefined}
                    >
                      {TEAM_ROLES.map((option) => (
                        <option key={option.value} value={option.value}>
                          {option.label}
                        </option>
                      ))}
                    </Select>
                  </div>
                  {errors[`teams[${index}].teamId`] || errors[`teams[${index}].role`] ? (
                    <p className="text-[13px] text-destructive first-letter:uppercase" role="alert">
                      {errors[`teams[${index}].teamId`] ?? errors[`teams[${index}].role`]}
                    </p>
                  ) : null}
                </div>
              ))}
              {teams.isError ? (
                <p className="text-[13px] text-destructive">{errorMessage(teams.error)}</p>
              ) : pickableTeams.length > teamRows.length ? (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => {
                    setTeamRows((rows) => [...rows, { key: nextKey, teamId: "", role: DEFAULT_TEAM_ROLE }]);
                    setNextKey((key) => key + 1);
                  }}
                >
                  <Plus /> Add access team
                </Button>
              ) : teams.isSuccess && pickableTeams.length === 0 ? (
                <p className="text-[13px] text-muted-foreground">No other access teams exist yet.</p>
              ) : null}
            </fieldset>
          ) : null}

          {general ? (
            <Callout tone="danger" title="Could not add this person">
              {general}
            </Callout>
          ) : null}

          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              onClick={() => {
                reset();
                onOpenChange(false);
              }}
            >
              Cancel
            </Button>
            <Button type="submit" loading={create.isPending}>
              Add person
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
