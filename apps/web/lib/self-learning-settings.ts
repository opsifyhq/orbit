/**
 * The self-learning settings form: number fields are edited as text and checked on save
 * against the API's limits (`SelfLearningSettings::validate`), so an emptied field is an
 * error next to it instead of a silent 0 the server refuses with one generic message.
 * Kept free of React so plain `node --test` tests can import it.
 */

export type SelfLearningSettings = {
  enabled: boolean;
  mode: "propose" | "auto_apply_instructions";
  resources: string[];
  minToolCalls: number;
  minTokens: number;
  maxProposalsPerDay: number;
  providerId: string | null;
  model: string | null;
  timeoutSeconds: number;
  maxOutputTokens: number;
};

/** The number fields the form edits, with the range the API accepts. */
export const SELF_LEARNING_LIMITS = {
  minToolCalls: { min: 1, max: 10_000 },
  minTokens: { min: 1, max: 10_000_000 },
  maxProposalsPerDay: { min: 1, max: 1_000 },
  maxOutputTokens: { min: 1, max: 4_096 },
} as const;

export type SelfLearningNumberField = keyof typeof SELF_LEARNING_LIMITS;

export type SelfLearningDraft = Omit<SelfLearningSettings, SelfLearningNumberField> &
  Record<SelfLearningNumberField, string>;

export type SelfLearningErrors = Partial<Record<SelfLearningNumberField | "model", string>>;

export function selfLearningDraft(settings: SelfLearningSettings): SelfLearningDraft {
  return {
    ...settings,
    minToolCalls: String(settings.minToolCalls),
    minTokens: String(settings.minTokens),
    maxProposalsPerDay: String(settings.maxProposalsPerDay),
    maxOutputTokens: String(settings.maxOutputTokens),
  };
}

/** The settings to save, or the errors to show next to their fields. */
export function parseSelfLearningDraft(
  draft: SelfLearningDraft,
): { settings: SelfLearningSettings; errors: null } | { settings: null; errors: SelfLearningErrors } {
  const errors: SelfLearningErrors = {};
  const numbers = {} as Record<SelfLearningNumberField, number>;
  for (const field of Object.keys(SELF_LEARNING_LIMITS) as SelfLearningNumberField[]) {
    const { min, max } = SELF_LEARNING_LIMITS[field];
    const text = draft[field].trim();
    const value = Number(text);
    if (!text || !Number.isInteger(value) || value < min || value > max) {
      errors[field] = `Enter a whole number from ${min.toLocaleString("en-US")} to ${max.toLocaleString("en-US")}.`;
    } else {
      numbers[field] = value;
    }
  }
  const model = draft.model?.trim() || null;
  // Without a model the server keeps the provider but never calls it.
  if (draft.providerId && !model) errors.model = "Enter the model the analysis provider should use.";
  if (Object.keys(errors).length) return { settings: null, errors };
  return { settings: { ...draft, ...numbers, model }, errors: null };
}
