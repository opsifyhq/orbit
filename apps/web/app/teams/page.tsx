import { redirect } from "next/navigation";

/** Access teams moved under Access. */
export default function LegacyTeamsPage() {
  redirect("/access/teams");
}
