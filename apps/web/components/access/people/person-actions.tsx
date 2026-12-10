"use client";

import { useState, type ReactNode } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { ChoiceCard } from "@/components/ui/choice-card";
import { useConfirm } from "@/components/ui/confirm";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { BUILTIN_ORG_ROLES, ORG_ROLE_HINTS, orgRoleLabel } from "@/lib/access";

import {
  PEOPLE_KEYS,
  canGrantRole,
  patchPersonRole,
  isPrivilegedRole,
  personName,
  useCustomRoles,
  usePeoplePermissions,
  usePersonMutations,
  type Person,
} from "./data";

/** What a role change does that is worth stopping for, or null when it is routine. */
function roleChangeConsequence(person: Person, next: string, isSelf: boolean): string | null {
  const name = isSelf ? "You" : personName(person);
  const from = person.role;
  if (from === next) return null;
  if (isSelf) {
    return "You may lose access to this page straight away, and only another owner can change it back.";
  }
  if (next === "owner") {
    return `${name} gets full control, including people, roles and installation-wide settings. Only an owner can take it away again.`;
  }
  if (next === "admin") {
    return `${name} can see and manage every resource and access team in the organization, whatever its visibility.`;
  }
  if (isPrivilegedRole(from)) {
    return `${name} loses ${orgRoleLabel(from)} rights straight away and keeps only what the new role and their access teams allow.`;
  }
  return null;
}

/**
 * The role picker for one person. Routine changes apply with an undo toast; changes to or
 * from Owner or Admin (and any change to your own role) say what they do before the button
 * commits them.
 */
function RoleDialog({ person, onClose }: { person: Person; onClose: () => void }) {
  const { myId, myRole, permissions } = usePeoplePermissions();
  const roles = useCustomRoles();
  const { setRole } = usePersonMutations();
  const queryClient = useQueryClient();
  const [choice, setChoice] = useState(person.role);
  const isSelf = person.id === myId;
  const customRoles = roles.data ?? [];
  const options = [
    ...BUILTIN_ORG_ROLES.map((role) => ({ value: role, description: ORG_ROLE_HINTS[role] })),
    ...customRoles.map((role) => ({
      value: role.name,
      description: `Custom role · ${role.permissions.length} permission${role.permissions.length === 1 ? "" : "s"}`,
    })),
  ];
  // A role outside the list (a deleted custom role) stays visible as the current value.
  if (!options.some((option) => option.value === person.role)) {
    options.push({ value: person.role, description: "Current role" });
  }
  const consequence = roleChangeConsequence(person, choice, isSelf);
  const name = personName(person);

  function apply() {
    const previous = person.role;
    const next = choice;
    const routine = consequence === null;
    setRole.mutate(
      { id: person.id, role: next },
      {
        onSuccess: () => {
          onClose();
          const message = `${name} is now ${orgRoleLabel(next)}`;
          if (!routine) {
            toast.success(message);
            return;
          }
          toast.success(message, {
            // Long enough to read the toast and reach Undo.
            duration: 8000,
            action: {
              label: "Undo",
              // The dialog is gone by now, so undo does not go through its mutation.
              onClick: () =>
                void patchPersonRole(person.id, previous)
                  .then(() => {
                    void queryClient.invalidateQueries({ queryKey: PEOPLE_KEYS.users });
                    toast.success(`${name} is ${orgRoleLabel(previous)} again`);
                  })
                  .catch((error: unknown) => toast.error(errorMessage(error))),
            },
          });
        },
        onError: (error) => toast.error(errorMessage(error)),
      },
    );
  }

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Change role · {name}</DialogTitle>
          <DialogDescription>
            The organization role decides what {isSelf ? "you" : "they"} may do everywhere. Access
            teams add resources on top of it.
          </DialogDescription>
        </DialogHeader>
        <div role="radiogroup" aria-label="Organization role" className="space-y-2">
          {options.map((option) => {
            const grantable =
              option.value === person.role ||
              canGrantRole(option.value, { myRole, permissions, customRoles });
            return (
              <ChoiceCard
                key={option.value}
                roving
                selected={choice === option.value}
                onSelect={() => setChoice(option.value)}
                disabled={!grantable}
                title={orgRoleLabel(option.value)}
                trailing={
                  option.value === person.role ? (
                    <span className="shrink-0 text-xs font-medium text-muted-foreground">Current</span>
                  ) : null
                }
                description={
                  grantable
                    ? option.description
                    : option.value === "owner"
                      ? "Only an owner can make someone an owner."
                      : "You cannot grant a role with permissions you do not have."
                }
              />
            );
          })}
        </div>
        {consequence ? (
          <Callout tone="warning" title={`Change to ${orgRoleLabel(choice)}?`}>
            {consequence}
          </Callout>
        ) : null}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant={consequence && !isPrivilegedRole(choice) ? "destructive" : "default"}
            loading={setRole.isPending}
            disabled={choice === person.role}
            onClick={apply}
          >
            {choice === person.role ? "Change role" : `Make ${orgRoleLabel(choice)}`}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/**
 * Change role, deactivate and reactivate, shared by the People list and a person's page.
 * Render `dialog` once; call the functions from menus and buttons.
 */
export function usePersonActions(): {
  changeRole: (person: Person) => void;
  deactivatePerson: (person: Person) => Promise<void>;
  reactivatePerson: (person: Person) => Promise<void>;
  dialog: ReactNode;
} {
  const confirm = useConfirm();
  const { deactivate, reactivate } = usePersonMutations();
  const [editing, setEditing] = useState<Person | null>(null);

  async function deactivatePerson(person: Person) {
    const name = personName(person);
    const ok = await confirm({
      title: `Deactivate ${name}?`,
      description:
        "They can no longer sign in, their API tokens stop working and scheduled work running as them fails. Nothing they own is deleted, and you can reactivate them later. Their seat is freed.",
      confirmLabel: "Deactivate",
      destructive: true,
    });
    if (!ok) return;
    deactivate.mutate(person.id, {
      onSuccess: () => toast.success(`${name} deactivated`),
      onError: (error) => toast.error(errorMessage(error)),
    });
  }

  async function reactivatePerson(person: Person) {
    const name = personName(person);
    const ok = await confirm({
      title: `Reactivate ${name}?`,
      description: `They can sign in again with their ${orgRoleLabel(person.role)} role and access teams, and they take a seat again.`,
      confirmLabel: "Reactivate",
    });
    if (!ok) return;
    reactivate.mutate(person.id, {
      onSuccess: () => toast.success(`${name} reactivated`),
      onError: (error) => toast.error(errorMessage(error)),
    });
  }

  return {
    changeRole: setEditing,
    deactivatePerson,
    reactivatePerson,
    dialog: editing ? <RoleDialog key={editing.id} person={editing} onClose={() => setEditing(null)} /> : null,
  };
}
