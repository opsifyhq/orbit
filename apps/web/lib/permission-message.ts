import { PERMISSION_LABELS } from "./access.ts";
import { cannotSentence, whoCan } from "./role-can.ts";

/**
 * The API refuses a request a role may not make with "missing permission agents:write".
 * A person reads a sentence instead of the code (#950 U7). Screens hide what a role cannot
 * do, so this is only reached by a custom role or a screen that has not caught up. Any
 * other refusal (no access to one resource, no role mapped) keeps its own message.
 */
const MISSING_PERMISSION = /^missing permission ([a-z_]+:[a-z_]+|\S+)$/i;

export function permissionMessage(message: string): string {
  const match = MISSING_PERMISSION.exec(message.trim());
  if (!match) return message;
  const permission = match[1];
  const label = PERMISSION_LABELS[permission];
  // One permission gates agent teams, workers, notifications, variable sets and settings:
  // naming only "installation settings" would be wrong for most of what it refuses.
  if (permission === "settings:write") {
    return `Your role cannot change agent teams, workers, notifications, worker variables or settings. Ask ${whoCan(permission)}.`;
  }
  if (!label) return "Your role cannot do this. Ask an Owner.";
  return cannotSentence(undefined, permission, label.charAt(0).toLowerCase() + label.slice(1));
}
