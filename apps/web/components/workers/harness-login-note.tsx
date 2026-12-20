import { harnessLogin } from "@/lib/add-worker";
import { brandName } from "@/lib/presentation";

/**
 * What a harness needs to sign in and where that goes, said before a worker is started.
 * Nothing for a harness ORBIT has no facts about.
 */
export function HarnessLoginNote({ harness, target }: { harness: string; target: string }) {
  const login = harnessLogin(harness);
  if (!login) return null;
  return (
    <div className="space-y-1.5 rounded-lg border bg-subtle px-4 py-3 text-[13px] text-muted-foreground">
      <p className="text-sm font-medium text-foreground">What {brandName(harness)} needs to sign in</p>
      {login.none ? <p>{login.none}</p> : null}
      {login.managed ? <p>{login.managed}</p> : null}
      {login.own ? <p>{login.own}</p> : null}
      {login.where ? <p>{login.where(target)}</p> : null}
      {login.own ? <p>Sign-in files and keys are secrets. Keep them out of Git, chat and logs.</p> : null}
    </div>
  );
}
