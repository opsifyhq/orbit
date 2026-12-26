"""Run only with the disposable namespace and package options from lifecycle.py."""

import lifecycle as lab
from fixed_release import apply, fixed

ns = lab.ns
k = lab.k
check = lab.check
run = lab.run
report = lab.report
canary = lab.token


def observe(pod):
    name = pod["metadata"]["name"]
    spec = pod["spec"]
    check(not spec["automountServiceAccountToken"], "worker requested a token")
    check(spec["serviceAccountName"] == (ns + "-application"), "worker identity")
    check(spec["securityContext"]["seccompProfile"]["type"] == "RuntimeDefault", "seccomp")
    container = spec["containers"][0]
    check(container["securityContext"]["capabilities"]["drop"] == ["ALL"], "capabilities")
    check(container["securityContext"]["allowPrivilegeEscalation"] is False, "privilege escalation")
    check(container["resources"]["limits"]["memory"], "missing memory limit")
    cmd = ["exec", name, "--", "sh", "-ec"]
    uid = run(k + cmd + ["id -u"])
    check(uid == "12001", "worker UID")
    run(
        k
        + cmd
        + [
            "test ! -e /var/run/secrets/kubernetes.io/serviceaccount/token; d=$(mktemp -d /tmp/check.XXXXXX); echo ok > $d/result; test $(cat $d/result) = ok; unlink $d/result; rmdir $d"
        ]
    )
    run(k + cmd + ["test ! -w /"])
    check(canary not in run(k + cmd + ["env"]), "unexpected credential in worker environment")
    check(
        canary not in run(k + ["logs", name, "--tail=100"]), "unexpected credential in worker logs"
    )
    report("verified worker identity, limits, scratch write, absent token and isolated environment")


def exercise():
    values = fixed()
    values["serviceAccount"] = {"create": True, "name": ns + "-application"}
    values["podSecurityContext"] = {"runAsUser": 12001, "runAsGroup": 12001, "fsGroup": 12001}
    apply("install", values)
    for item in lab.get("pods"):
        spec = item["spec"]
        check(spec["automountServiceAccountToken"] is False, "unexpected API token mount")
    marker, issued = lab.verify()
    values["worker"] = {"enabled": True, "token": issued}
    apply("upgrade", values)
    lab.verify(marker)
    web = next(x for x in lab.get("pod") if x["metadata"]["name"].startswith(ns + "-web-"))
    run(
        k
        + [
            "exec",
            web["metadata"]["name"],
            "--",
            "sh",
            "-ec",
            "test ! -w /; test -w /app/apps/web/.next/cache; test -w /tmp",
        ]
    )
    worker = next(x for x in lab.get("pod") if x["metadata"]["name"].startswith(ns + "-worker-"))
    observe(worker)
    events = run(
        k
        + [
            "get",
            "events",
            "--field-selector=involvedObject.name=" + worker["metadata"]["name"],
            "-o",
            "json",
        ]
    )
    check(canary not in events, "credential in cluster events")


lab.cycle(exercise)
report("PASS restricted")
