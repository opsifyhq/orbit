"use client";

import { useEffect, useId, useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { PEOPLE_KEYS } from "@/components/access/people/data";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Checkbox } from "@/components/ui/checkbox";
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
import { ALL_PERMISSIONS, BUILTIN_ORG_ROLES, PERMISSION_GROUPS, hasPermission, permissionLabel } from "@/lib/access";
import { request, validationDetails } from "@/lib/http";

export type CustomRole = { id: string; name: string; permissions: string[] };

export const customRolesQueryKey = ["custom-roles"] as const;

/** A custom role's permissions as a full list: `*` (every permission) is shown ticked. */
function expand(permissions: readonly string[]): string[] {
  return permissions.includes("*") ? [...ALL_PERMISSIONS] : ALL_PERMISSIONS.filter((p) => permissions.includes(p));
}

/**
 * Create or edit a custom role. Permissions are grouped so sixteen checkboxes read as
 * three choices, and the ones the signed-in person does not hold are disabled: the API
 * refuses to let anyone grant what they do not have.
 */
export function RoleDialog({
  open,
  onOpenChange,
  role,
  held,
  existingNames,
  assignedCount,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** The role being edited; `null` creates a new one. */
  role: CustomRole | null;
  /** The signed-in person's permissions. */
  held: readonly string[] | undefined;
  existingNames: readonly string[];
  /** How many people have the edited role, when known. */
  assignedCount: number | undefined;
}) {
  const queryClient = useQueryClient();
  const formId = useId();
  const [name, setName] = useState("");
  const [permissions, setPermissions] = useState<string[]>([]);
  const [nameError, setNameError] = useState<string | null>(null);
  const [serverError, setServerError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setName(role?.name ?? "");
    setPermissions(role ? expand(role.permissions) : []);
    setNameError(null);
    setServerError(null);
  }, [open, role]);


  const save = useMutation({
    mutationFn: () => {
      // A role stored as `*` keeps `*` (which also covers permissions added later) while
      // every box stays ticked.
      const keepsWildcard =
        role?.permissions.includes("*") && ALL_PERMISSIONS.every((p) => permissions.includes(p));
      const body = { name: name.trim(), permissions: keepsWildcard ? ["*"] : permissions };
      return request<CustomRole>(role ? `/api/v1/roles/${role.id}` : "/api/v1/roles", {
        method: role ? "PATCH" : "POST",
        body: JSON.stringify(body),
      });
    },
    onSuccess: (saved) => {
      toast.success(role ? `Role ${saved.name} saved` : `Role ${saved.name} created`);
      void queryClient.invalidateQueries({ queryKey: customRolesQueryKey });
      // A new name is stored with the people who have the role.
      void queryClient.invalidateQueries({ queryKey: PEOPLE_KEYS.users });
      onOpenChange(false);
    },
    onError: (error) => {
      const field = validationDetails(error).find((detail) => detail.path === "name");
      if (field) setNameError(field.message);
      else setServerError(errorMessage(error));
    },
  });

  function submit() {
    setServerError(null);
    const trimmed = name.trim();
    let problem: string | null = null;
    if (!trimmed) problem = "Give the role a name.";
    else if (BUILTIN_ORG_ROLES.some((builtin) => builtin === trimmed.toLowerCase())) {
      problem = "Owner, Admin, Operator and Viewer are the built-in roles; choose another name.";
    } else if (trimmed !== role?.name && existingNames.includes(trimmed)) {
      problem = "A custom role with this name already exists.";
    }
    setNameError(problem);
    if (problem) {
      document.getElementById(`${formId}-name`)?.focus();
      return;
    }
    if (!permissions.length || save.isPending) return;
    save.mutate();
  }

  // Until the signed-in person's permissions are known, leave every box open; the API
  // still refuses a grant beyond them.
  const grantable = (permission: string) => held === undefined || hasPermission(held, permission);
  const someUngrantable = held !== undefined && ALL_PERMISSIONS.some((permission) => !hasPermission(held, permission));
  const missing = !name.trim() ? "Give the role a name." : !permissions.length ? "Choose at least one permission." : null;

  function toggle(permission: string, checked: boolean) {
    setPermissions((current) =>
      checked
        ? ALL_PERMISSIONS.filter((p) => p === permission || current.includes(p))
        : current.filter((p) => p !== permission),
    );
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-xl">
        <DialogHeader>
          <DialogTitle>{role ? `Edit role ${role.name}` : "New custom role"}</DialogTitle>
          <DialogDescription>
            A custom role replaces the built-in role for the people who have it: they may do exactly what
            you tick here. Access teams still decide which resources they see.
          </DialogDescription>
        </DialogHeader>
        <form
          className="space-y-5"
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            submit();
          }}
        >
          <Field
            label="Name"
            htmlFor={`${formId}-name`}
            error={nameError}
            hint={
              role && assignedCount
                ? `${assignedCount} ${assignedCount === 1 ? "person has" : "people have"} this role; a new name applies to them too.`
                : "Shown exactly as you type it, for example Release manager."
            }
          >
            <Input
              id={`${formId}-name`}
              value={name}
              maxLength={80}
              onChange={(event) => {
                setName(event.target.value);
                if (nameError) setNameError(null);
              }}
            />
          </Field>

          <fieldset className="space-y-4">
            <legend className="text-sm font-medium">Permissions</legend>
            {PERMISSION_GROUPS.map((group) => {
              const inGroup = group.permissions as readonly string[];
              const selectable = inGroup.filter(grantable);
              const chosen = inGroup.filter((p) => permissions.includes(p));
              const all = selectable.length > 0 && selectable.every((p) => permissions.includes(p));
              const groupId = `${formId}-${group.label}`;
              return (
                <div key={group.label} role="group" aria-labelledby={groupId} className="rounded-lg border">
                  <label className="flex min-h-11 cursor-pointer items-center gap-3 border-b bg-subtle px-3 py-2 has-[:disabled]:cursor-not-allowed">
                    <Checkbox
                      checked={all}
                      indeterminate={!all && chosen.length > 0}
                      disabled={selectable.length === 0}
                      aria-label={`All of ${group.label}`}
                      onChange={(event) =>
                        setPermissions((current) =>
                          event.target.checked
                            ? ALL_PERMISSIONS.filter((p) => current.includes(p) || selectable.includes(p))
                            : current.filter((p) => !selectable.includes(p)),
                        )
                      }
                    />
                    <span id={groupId} className="min-w-0 flex-1 text-sm font-medium">
                      {group.label}
                    </span>
                    <span className="tabular text-xs text-muted-foreground">
                      {chosen.length} of {inGroup.length}
                    </span>
                  </label>
                  <div className="grid gap-x-2 p-1.5 sm:grid-cols-2">
                    {inGroup.map((permission) => {
                      const allowed = grantable(permission);
                      return (
                        <label
                          key={permission}
                          title={allowed ? permission : `${permission}: you do not hold this permission, so you cannot grant it`}
                          className="flex min-h-10 cursor-pointer items-center gap-3 rounded-md px-1.5 text-sm transition-colors hover:bg-muted/50 has-[:disabled]:cursor-not-allowed has-[:disabled]:text-muted-foreground has-[:disabled]:hover:bg-transparent"
                        >
                          <Checkbox
                            checked={permissions.includes(permission)}
                            disabled={!allowed}
                            onChange={(event) => toggle(permission, event.target.checked)}
                          />
                          <span className="min-w-0">{permissionLabel(permission)}</span>
                        </label>
                      );
                    })}
                  </div>
                </div>
              );
            })}
            {someUngrantable ? (
              <p className="text-[13px] text-muted-foreground">
                Greyed-out permissions are ones you do not hold yourself, so you cannot grant them.
              </p>
            ) : null}
          </fieldset>

          {serverError ? (
            <Callout tone="danger" title={role ? "The role was not saved" : "The role was not created"}>
              {serverError}
            </Callout>
          ) : null}

          <DialogFooter className="items-center">
            {missing ? <p className="text-[13px] text-muted-foreground sm:mr-auto">{missing}</p> : null}
            <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button type="submit" loading={save.isPending} disabled={Boolean(missing)}>
              {role ? "Save role" : "Create role"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
