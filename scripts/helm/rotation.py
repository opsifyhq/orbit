"""External credential rotation with synthetic values and release-only cleanup."""

import base64
import hashlib
import json
import secrets
from urllib.error import HTTPError

import lifecycle as lab

ns, k, h = lab.ns, lab.k, lab.h
run, report, check = lab.run, lab.report, lab.check
key = base64.b64encode(secrets.token_bytes(32)).decode()
password = secrets.token_hex(18)
pin = hashlib.sha256(key.encode()).hexdigest()
original, rotated, replacement = [secrets.token_hex(32) for _ in range(3)]
canaries = [key, original, rotated, replacement]
canaries += [base64.b64encode(c.encode()).decode() for c in canaries]
owned = {}


def write(name, token, master=key):
    data = {
        "master-key": master,
        "dev-token": token,
        "database-url": f"postgres://orbit:{password}@{ns}-postgresql:5432/orbit?sslmode=disable",
    }
    meta = {"name": name}
    verb = "create"
    if name in owned:
        current = json.loads(run(k + ["get", "secret", name, "-o", "json"]))["metadata"]
        check(current["uid"] == owned[name], "credential ownership changed")
        meta["resourceVersion"] = current["resourceVersion"]
        verb = "replace"
    doc = {"apiVersion": "v1", "kind": "Secret", "metadata": meta, "stringData": data}
    owned[name] = json.loads(run(k + [verb, "-f", "-", "-o", "json"], json.dumps(doc)))["metadata"][
        "uid"
    ]


def scan(raw):
    check(not any(c in raw for c in canaries), "synthetic credential exposed")


def verify(active, revoked=None):
    p, url = lab.forward("api", 8080)
    try:
        lab.token = active
        scan(json.dumps(lab.request(url + "/api/v1/agents")))
        if revoked:
            lab.token = revoked
            try:
                lab.request(url + "/api/v1/agents")
            except HTTPError as error:
                check(error.code in (401, 403), "unexpected refusal")
            else:
                raise RuntimeError("previous token still works")
    finally:
        p.terminate()
        p.wait(timeout=10)
    for command in ["manifest", "notes", "values"]:
        scan(run(h + ["get", command, ns]))
    run(k + ["rollout", "status", "deploy/" + ns + "-api", "--timeout=90s"], timeout=110)
    active = [p for p in lab.get("pod") if not p["metadata"].get("deletionTimestamp")]
    check(len(active) == 4, "expected four current workload pods")
    for pod in active:
        name = pod["metadata"]["name"]
        scan(run(k + ["logs", name, "--tail=100"]))
        scan(
            run(k + ["get", "events", "--field-selector=involvedObject.name=" + name, "-o", "json"])
        )
    report("authentication and disclosure checks passed")


def exercise():
    first = ns + "-source"
    second = ns + "-replacement"
    values = {
        "auth": {"dev": {"allowAnonymous": False}},
        "ingress": {"enabled": False},
        "launcher": {"enabled": False, "admissionPolicy": {"enabled": False}},
        "secrets": {
            "create": False,
            "existingSecret": first,
            "masterKey": "",
            "masterKeySha256": pin,
        },
        "platform": {"seedDemo": False, "seedWorkerProfile": False},
        "postgresql": {"password": password},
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
        scan(
            run(
                h
                + [
                    verb,
                    ns,
                    str(lab.args.package.resolve()),
                    "--wait",
                    "--timeout",
                    "240s",
                    "-f",
                    "-",
                ],
                json.dumps(values),
                300,
            )
        )

    write(first, original)
    apply("install")
    verify(original)
    write(first, rotated)
    run(k + ["rollout", "restart", "deployment/" + ns + "-api"])
    run(k + ["rollout", "status", "deployment/" + ns + "-api", "--timeout=100s"], timeout=120)
    verify(rotated, original)
    changed = base64.b64encode(secrets.token_bytes(32)).decode()
    write(second, replacement, changed)
    values["secrets"]["existingSecret"] = second
    import subprocess

    result = subprocess.run(
        h + ["upgrade", ns, str(lab.args.package.resolve()), "--dry-run=server", "-f", "-"],
        input=json.dumps(values),
        capture_output=True,
        check=False,
        text=True,
        timeout=60,
    )
    scan(result.stdout + result.stderr)
    check(
        result.returncode != 0 and "master-key is missing, changed" in result.stderr,
        "master-key guard not observed",
    )
    report("destructive key change refused")
    write(second, replacement)
    apply("upgrade")
    verify(replacement, rotated)
    run(h + ["uninstall", ns, "--wait", "--timeout", "120s"], timeout=150)
    for name, uid in owned.items():
        check(
            run(k + ["get", "secret", name, "-o", "jsonpath={.metadata.uid}"]) == uid,
            "external Secret lost",
        )
    apply("install")
    verify(replacement, original)
    report("reinstall retained external references")


try:
    lab.cycle(exercise)
finally:
    for name, uid in owned.items():
        check(
            run(k + ["get", "secret", name, "-o", "jsonpath={.metadata.uid}"]) == uid,
            "external Secret changed",
        )
        run(k + ["delete", "secret", name])
report("PASS rotation")
