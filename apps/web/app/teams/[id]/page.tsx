import { redirect } from "next/navigation";

/** Access teams moved under Access; the hash (#members) survives a client redirect. */
export default async function LegacyTeamPage({ params }: { params: Promise<{ id: string }> }) {
  const { id } = await params;
  redirect(`/access/teams/${id}`);
}
