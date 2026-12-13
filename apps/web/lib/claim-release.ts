/**
 * What the queue says about the claim label of an item that was cancelled before it
 * ran (#700). Quiet once the label is off the issue.
 */
export function claimReleaseLine(
  item: { status: string; releaseState?: string | null; releaseError?: string | null },
  claimLabel?: string | null,
): { text: string; attention: boolean } | null {
  if (item.status !== "cancelled") return null;
  const label = claimLabel ? `The label ${claimLabel}` : "The claim label";
  const reason = (item.releaseError ?? "").trim().replace(/\.$/, "");
  if (item.releaseState === "pending") {
    return {
      text: `${label} is still on the issue. ORBIT tries again the next time the team's work source is polled${reason ? ` (last attempt: ${reason})` : ""}.`,
      attention: false,
    };
  }
  if (item.releaseState === "kept") {
    return {
      text: `${label} stays on the issue${reason ? `: ${reason}` : ""}. Remove it there when nobody else is working on the issue.`,
      attention: true,
    };
  }
  return null;
}
