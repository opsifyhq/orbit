/**
 * Number fields in settings forms are edited as text and checked on save, so an emptied
 * field is an error next to it instead of a silent 0 the server refuses with one generic
 * message. Kept free of React so plain `node --test` tests can import it.
 */

/** The largest value an API `u32` setting accepts. */
export const U32_MAX = 4_294_967_295;

const format = (value: number) => value.toLocaleString("en-US");

/**
 * The whole number typed into a field, or the error to show next to it. Without `max`
 * the field only has the API's `u32` ceiling, which the message leaves out until it is hit.
 */
export function parseWholeNumber(
  text: string,
  min: number,
  max?: number,
): { value: number; error: null } | { value: null; error: string } {
  const trimmed = text.trim();
  const value = Number(trimmed);
  const ceiling = max ?? U32_MAX;
  const range = max === undefined ? `of at least ${format(min)}` : `from ${format(min)} to ${format(max)}`;
  if (!trimmed || !Number.isInteger(value) || value < min) {
    return { value: null, error: `Enter a whole number ${range}.` };
  }
  if (value > ceiling) return { value: null, error: `Enter a whole number from ${format(min)} to ${format(ceiling)}.` };
  return { value, error: null };
}
