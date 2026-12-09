/**
 * Approval mode labels, the same in Agent Studio and on the agent page. `writes` behaves
 * exactly like `always` in the platform (`evaluate_capability`), so it is not offered as a
 * separate choice; an agent stored with it reads as "always" and keeps its value until
 * someone picks another.
 */
export type ApprovalMode = "auto" | "always" | "writes";

export const APPROVAL_MODE_CHOICES: Array<{ value: "auto" | "always"; label: string }> = [
  { value: "auto", label: "Follow the autonomy level" },
  { value: "always", label: "Ask for approval for every write and side effect" },
];

export function approvalModeLabel(mode: ApprovalMode | string): string {
  return mode === "auto" ? APPROVAL_MODE_CHOICES[0].label : APPROVAL_MODE_CHOICES[1].label;
}
