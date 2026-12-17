"""Run only with the disposable namespace and package options from lifecycle.py."""

import base64
import json
import secrets

import lifecycle as lab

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
    values = {
        "auth": {"dev": {"allowAnonymous": False, "token": lab.token}},
        "ingress": {"enabled": False},
        "launcher": {"enabled": False, "admissionPolicy": {"enabled": False}},
        "secrets": {"masterKey": base64.b64encode(secrets.token_bytes(32)).decode()},
        "platform": {"seedDemo": False, "seedWorkerProfile": False},
        "serviceAccount": {"create": True, "name": ns + "-application"},
        "podSecurityContext": {"runAsUser": 12001, "runAsGroup": 12001, "fsGroup": 12001},
        "postgresql": {"password": secrets.token_hex(16)},
    }
    if lab.args.preloaded:
        values["imagePullPolicy"] = "Never"
    for component, image in [
        ("postgresql", lab.args.postgres_image),
        ("nats", lab.args.nats_image),
    ]:
        if image:
            values.setdefault(component, {})["image"] = image

    def apply(verb):
        lab.preflight(values)
        run(
            lab.h
            + [verb, ns, str(lab.args.package.resolve()), "--wait", "--timeout", "240s", "-f", "-"],
            json.dumps(values),
            300,
        )

    apply("install")
    for item in lab.get("pods"):
        spec = item["spec"]
        check(spec["automountServiceAccountToken"] is False, "unexpected API token mount")
    marker, issued = lab.verify()
    values["worker"] = {"enabled": True, "token": issued}
    apply("upgrade")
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
