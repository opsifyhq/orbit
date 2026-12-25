/**
 * The access chosen on a create form. It goes with the create request, so the new item is
 * never visible to others first.
 */
export type NewItemAccess = { visibility: string; ownerTeamId?: string };

/** A create path with the chosen access as the API's query parameters. */
export function withNewItemAccess(path: string, access?: NewItemAccess): string {
  if (!access) return path;
  const query = new URLSearchParams({ visibility: access.visibility });
  if (access.ownerTeamId) query.set("ownerTeamId", access.ownerTeamId);
  return `${path}?${query}`;
}

/**
 * What an edit page does after the resource itself was saved, given whether the deferred
 * access (sharing) change was saved too. A refused access change is never reported as a
 * plain success: the user stays on the form, so the pending access edit is still there to
 * fix or retry.
 */
export type ResourceSaveOutcome = {
  tone: "success" | "warning";
  message: string;
  /** Where to go next; null keeps the user on the current form. */
  href: string | null;
};

export function resourceSaveOutcome(options: {
  /** Success text when everything saved, e.g. "Agent saved". */
  saved: string;
  /** The resource's page, e.g. `/agents/<id>`. */
  href: string;
  accessSaved: boolean;
}): ResourceSaveOutcome {
  const { saved, href, accessSaved } = options;
  if (accessSaved) return { tone: "success", message: saved, href };
  return {
    tone: "warning",
    message: `${saved}, but access could not be updated. Fix it and use Save access.`,
    href: null,
  };
}

/**
 * Saves an existing item and then the access chosen for it. The access is a request of its
 * own, so it can be refused when the item is saved: `accessSaved` is false only then.
 * `access` is the handle itself, not a ref: leaving during the save empties the ref, and the
 * choice would be lost without a word. Null when there is no access to save afterwards: the
 * page has no access fields, or the item is new and its access went with the create request.
 */
export async function saveThenAccess<T extends { id: string }>(
  save: () => Promise<T>,
  access: { save: (id: string) => Promise<boolean> } | null,
): Promise<{ item: T; accessSaved: boolean }> {
  const item = await save();
  return { item, accessSaved: (await access?.save(item.id)) ?? true };
}
