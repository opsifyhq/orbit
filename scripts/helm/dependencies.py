"""Namespace-only dependency qualification with disposable synthetic data."""

import base64
import json
import secrets
import time
from urllib.parse import quote

import lifecycle as lab

release = lab.ns
k, run, check, report = lab.k, lab.run, lab.check, lab.report
password = secrets.token_hex(18) + ":@/%?+ #"
master = base64.b64encode(secrets.token_bytes(32)).decode()


def baseline():
    values = {
        "auth": {"dev": {"allowAnonymous": False, "token": lab.token}},
        "ingress": {"enabled": False},
        "launcher": {"enabled": False, "admissionPolicy": {"enabled": False}},
        "secrets": {"masterKey": master},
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
    return values


def apply(verb, values, name=release):
    lab.preflight(values)
    run(
        lab.h
        + [verb, name, str(lab.args.package.resolve()), "--wait", "--timeout", "240s", "-f", "-"],
        json.dumps(values),
        300,
    )


def sql(query):
    return run(
        k
        + [
            "exec",
            "deployment/" + release + "-postgresql",
            "--",
            "psql",
            "-U",
            "orbit",
            "-Atc",
            query,
        ]
    )


def scale(component, replicas):
    name = "deployment/" + release + "-" + component
    obj = json.loads(run(k + ["get", name, "-o", "json"]))
    check(
        obj["metadata"]["annotations"]["meta.helm.sh/release-name"] == release, "ownership mismatch"
    )
    run(
        k
        + [
            "scale",
            name,
            "--replicas=" + str(replicas),
            "--resource-version=" + obj["metadata"]["resourceVersion"],
        ]
    )
    run(k + ["rollout", "status", name, "--timeout=100s"], timeout=120)
    if not replicas:
        check(
            not any(
                p["metadata"]["labels"].get("app.kubernetes.io/component") == component
                for p in lab.get("pod")
                if not p["metadata"].get("deletionTimestamp")
            ),
            "dependency still active",
        )


def negative_startup(client, external):
    selector = "app.kubernetes.io/instance=" + client + ",app.kubernetes.io/component=api"
    for index, key in enumerate(["missing-key", "wrong-password"]):
        external["externalDatabase"]["passwordKey"] = key
        lab.preflight(external)
        run(
            lab.h
            + [
                "upgrade" if index else "install",
                client,
                str(lab.args.package.resolve()),
                "-f",
                "-",
            ],
            json.dumps(external),
        )
        for _ in range(60):
            pods = json.loads(run(k + ["get", "pods", "-l", selector, "-o", "json"]))["items"]
            found = False
            for pod in pods:
                container = pod["spec"]["containers"][0]
                if not any(
                    e.get("valueFrom", {}).get("secretKeyRef", {}).get("key") == key
                    for e in container["env"]
                ):
                    continue
                statuses = pod["status"].get("containerStatuses", [])
                if not statuses:
                    continue
                state = statuses[0]
                check(not state["ready"], "invalid database credentials became ready")
                if not index:
                    found = (
                        state["state"].get("waiting", {}).get("reason")
                        == "CreateContainerConfigError"
                    )
                elif state["restartCount"]:
                    # A restart count can be visible before the previous log is available.
                    try:
                        logs = run(k + ["logs", pod["metadata"]["name"], "--previous", "--tail=30"])
                    except RuntimeError:
                        continue
                    found = "authentication failed" in logs.lower()
                if found:
                    break
            if found:
                break
            time.sleep(1)
        check(found, "expected failure was not observed")
        report(key + " startup refused")
    del external["externalDatabase"]["passwordKey"]


def pending_storage():
    name = release + "-pending"
    doc = {
        "apiVersion": "v1",
        "kind": "PersistentVolumeClaim",
        "metadata": {"name": name},
        "spec": {
            "storageClassName": name,
            "accessModes": ["ReadWriteOnce"],
            "resources": {"requests": {"storage": "1Mi"}},
        },
    }
    uid = json.loads(run(k + ["create", "-f", "-", "-o", "json"], json.dumps(doc)))["metadata"][
        "uid"
    ]
    try:
        time.sleep(2)
        claim = json.loads(run(k + ["get", "pvc", name, "-o", "json"]))
        check(claim["status"]["phase"] == "Pending", "missing storage class was not pending")
        report("unavailable storage class observed")
    finally:
        check(
            run(k + ["get", "pvc", name, "-o", "jsonpath={.metadata.uid}"]) == uid,
            "claim identity changed",
        )
        run(k + ["delete", "pvc", name, "--timeout=30s"])


def exercise():
    pending_storage()
    values = baseline()
    report("installing bundled dependencies")
    apply("install", values)
    marker, issued = lab.verify()
    values["worker"] = {"enabled": True, "token": issued}
    apply("upgrade", values)
    lab.verify(marker)
    before = {x["metadata"]["uid"] for x in lab.get("pvc")}
    check(len(before) == 2, "missing PVC")
    for idx, component in enumerate(["postgresql", "nats", "api"], start=2):
        report("interrupting " + component)
        scale(component, 0)
        time.sleep(3)
        scale(component, 1)
        if component != "api":
            run(k + ["rollout", "restart", "deployment/" + release + "-api"])
        lab.verify(marker)
        check(int(sql("select count(*) from executions")) == idx, "unexpected execution count")
        check(before == {x["metadata"]["uid"] for x in lab.get("pvc")}, "PVC replaced")
    report("durable marker, execution counts and PVC identity verified")
    scale("worker", 0)
    scale("api", 0)
    # A second Helm release sees only external services, never their PVCs.
    client = release + "-client"
    check(
        not run(k + ["get", "secrets", "-l", "owner=helm,name=" + client, "-o", "name"]),
        "client release collision",
    )
    secret = client + "-connection"
    host = release + "-postgresql"
    fields = {
        "host": host,
        "port": "5432",
        "dbname": "orbit",
        "user": "orbit",
        "password": password,
        "wrong-password": secrets.token_hex(18),
        "uri": f"postgres://orbit:{quote(password, safe='')}@{host}:5432/orbit?sslmode=disable",
        "bus": "nats://" + release + "-nats:4222",
    }
    doc = {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": secret}, "stringData": fields}
    uid = json.loads(run(k + ["create", "-f", "-", "-o", "json"], json.dumps(doc)))["metadata"][
        "uid"
    ]
    try:
        external = baseline()
        external.update(
            postgresql={"enabled": False},
            nats={"enabled": False},
            externalDatabase={"enabled": True, "existingSecret": secret, "sslMode": "disable"},
            externalNats={"enabled": True, "existingSecret": secret, "urlKey": "bus"},
        )
        negative_startup(client, external)
        for mode in ["split", "url", "memory"]:
            if mode == "url":
                external["externalDatabase"]["urlKey"] = "uri"
            if mode == "memory":
                external["externalNats"] = {"enabled": False}
            apply("upgrade", external, client)
            p, api = lab.forward("api", 8080, release=client)
            try:
                check(
                    lab.request(api + "/api/v1/agents/" + marker)["id"] == marker,
                    "external marker missing",
                )
                report("external " + mode + " marker verified")
            finally:
                p.terminate()
                p.wait(timeout=10)
        check(
            not run(k + ["get", "pvc", "-l", "app.kubernetes.io/instance=" + client, "-o", "name"]),
            "unexpected client PVC",
        )
    finally:
        run(
            lab.h + ["uninstall", client, "--ignore-not-found", "--wait", "--timeout", "120s"],
            timeout=150,
        )
        check(
            run(k + ["get", "secret", secret, "-o", "jsonpath={.metadata.uid}"]) == uid,
            "connection ownership changed",
        )
        run(k + ["delete", "secret", secret])


lab.cycle(exercise)
report("PASS dependencies")
