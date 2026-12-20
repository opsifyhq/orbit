/**
 * The auto mode settings form: number fields are edited as text and checked on save or
 * test against the API's rules (`AutoModeSettings::validate` in the API's decision.rs),
 * with each error next to its field. Kept free of React so `node --test` can import it.
 */
import { parseWholeNumber } from "./number-field.ts";

export type AutoModeSettings = {
  enabled: boolean;
  protocol: "openai_compatible" | "system_one";
  providerId: string | null;
  model: string | null;
  timeoutSeconds: number;
  maxOutputTokens: number;
  fallback: "ask" | "deny";
  maxCallsPerExecution: number;
  maxTokensPerExecution: number;
};

/** The number fields the form edits; no `max` means only the API's `u32` ceiling. */
export const AUTO_MODE_LIMITS: Record<AutoModeNumberField, { min: number; max?: number }> = {
  timeoutSeconds: { min: 1, max: 120 },
  maxOutputTokens: { min: 1, max: 4_096 },
  maxCallsPerExecution: { min: 1 },
  maxTokensPerExecution: { min: 1 },
};

export type AutoModeNumberField =
  | "timeoutSeconds"
  | "maxOutputTokens"
  | "maxCallsPerExecution"
  | "maxTokensPerExecution";

export type AutoModeDraft = Omit<AutoModeSettings, AutoModeNumberField> & Record<AutoModeNumberField, string>;

export type AutoModeErrors = Partial<Record<AutoModeNumberField | "providerId" | "model", string>>;

const NUMBER_FIELDS = Object.keys(AUTO_MODE_LIMITS) as AutoModeNumberField[];

export function autoModeDraft(settings: AutoModeSettings): AutoModeDraft {
  const draft = { ...settings } as unknown as AutoModeDraft;
  for (const field of NUMBER_FIELDS) draft[field] = String(settings[field]);
  return draft;
}

/**
 * The settings to save or test, or the errors to show next to their fields. Saving an
 * enabled configuration and testing any configuration both need a provider and a model.
 */
export function parseAutoModeDraft(
  draft: AutoModeDraft,
  purpose: "save" | "test",
): { settings: AutoModeSettings; errors: null } | { settings: null; errors: AutoModeErrors } {
  const errors: AutoModeErrors = {};
  const numbers = {} as Record<AutoModeNumberField, number>;
  for (const field of NUMBER_FIELDS) {
    const { min, max } = AUTO_MODE_LIMITS[field];
    const parsed = parseWholeNumber(draft[field], min, max);
    if (parsed.error === null) numbers[field] = parsed.value;
    else errors[field] = parsed.error;
  }
  const model = draft.model?.trim() || null;
  if (purpose === "test" || draft.enabled) {
    if (!draft.providerId) errors.providerId = "Choose the provider that runs the decision model.";
    if (!model) errors.model = "Enter the decision model.";
  }
  if (Object.keys(errors).length) return { settings: null, errors };
  return { settings: { ...draft, ...numbers, model }, errors: null };
}
