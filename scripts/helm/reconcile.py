"""Simulate a namespaced reconciliation loop with kubectl and client-side renders."""

import json
import re

import lifecycle as lab
from fixed_release import apply, fixed


def exercise():
    source = fixed()
    apply("install", source)
    marker, _ = lab.verify()
    name = lab.ns + "-sync"
    key = name + "-external"
    secret = {
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {"name": key},
        "stringData": {
            "dev-token": lab.token,
            "master-key": source["secrets"]["masterKey"],
            "uri": f"postgres://orbit:{source['postgresql']['password']}@{lab.ns}-postgresql:5432/orbit?sslmode=disable",
            "bus": f"nats://{lab.ns}-nats:4222",
        },
    }
    desired = {
        "namespaceOnly": True,
        "secrets": {"create": False, "existingSecret": key, "masterKey": ""},
        "auth": {"dev": {"allowAnonymous": False, "token": ""}},
        "platform": source["platform"],
        "launcher": source["launcher"],
        "ingress": {"enabled": False},
        "nats": {"enabled": False},
        "postgresql": {"enabled": False, "password": ""},
        "externalDatabase": {"enabled": True, "existingSecret": key, "urlKey": "uri"},
        "externalNats": {"enabled": True, "existingSecret": key, "urlKey": "bus"},
    }
    if lab.args.preloaded:
        desired["imagePullPolicy"] = "Never"

    def render():
        text = lab.run(
            lab.h + ["template", name, str(lab.args.package), "-f", "-"],
            json.dumps(desired),
        )
        kinds = re.findall(r"^kind: (.+)$", text, re.M)
        lab.check(
            sorted(kinds)
            == ["Deployment", "Deployment", "Service", "Service", "ServiceAccount"],
            "unexpected objects",
        )
        lab.check(
            all(v not in text for v in secret["stringData"].values()),
            "credential in desired state",
        )
        return text

    manifest = render()
    lab.check(render() == manifest, "nondeterministic render")
    kubectl = lab.k
    labels = "app.kubernetes.io/instance=" + name

    def owned(kinds):
        return json.loads(
            lab.run(kubectl + ["get", kinds, "-l", labels, "-o", "json"])
        )["items"]

    def pods():
        return {
            p["metadata"]["uid"]
            for p in owned("pods")
            if "deletionTimestamp" not in p["metadata"]
        }

    def sync(text):
        lab.run(
            kubectl
            + ["apply", "--server-side", "--field-manager=orbit-rehearsal", "-f", "-"],
            text,
        )
        for component in ("api", "web"):
            lab.run(
                kubectl
                + [
                    "rollout",
                    "status",
                    "deploy/" + name + "-" + component,
                    "--timeout=80s",
                ]
            )

    lab.check(not owned("deploy,service,serviceaccount"), "resource collision")
    # Refuse to adopt objects even when their labels differ.
    lab.check(
        not lab.run(
            kubectl + ["get", "--ignore-not-found", "-f", "-", "-o", "name"], manifest
        ),
        "name collision",
    )
    uid = json.loads(
        lab.run(kubectl + ["create", "-f", "-", "-o", "json"], json.dumps(secret))
    )["metadata"]["uid"]
    try:
        sync(manifest)
        original = pods()
        sync(render())
        lab.check(len(original) == 2 and pods() == original, "no-op replaced pods")
        desired["web"] = {"replicas": 2}
        sync(render())
        lab.check(len(pods()) == 3, "scale failed")
        # Reapply the stale one-replica snapshot under the same manager.
        sync(manifest)
        lab.check(len(pods()) == 2, "stale snapshot did not induce drift")
        sync(render())
        lab.check(len(pods()) == 3, "drift not repaired")
        lab.report("no-op preserved both pods, scale and drift repair passed")
    finally:
        for obj in owned("deploy,service,serviceaccount"):
            resource = obj["metadata"]["name"]
            lab.check(
                resource in (name, name + "-web", name + "-api"),
                "unexpected resource name",
            )
            lab.run(kubectl + ["delete", obj["kind"], resource, "--wait=true"])
        lab.check(not owned("deploy,service,serviceaccount"), "prune failed")
        lab.check(
            lab.run(kubectl + ["get", "secret", key, "-o", "jsonpath={.metadata.uid}"])
            == uid,
            "external Secret changed",
        )
        lab.run(kubectl + ["delete", "secret", key])
    proc, api = lab.forward("api", 8080)
    try:
        lab.check(
            lab.request(api + "/api/v1/agents/" + marker)["id"] == marker,
            "source state lost",
        )
    finally:
        proc.terminate()
        proc.wait(timeout=10)
    lab.report("pruned client, retained external identity and durable marker")


if __name__ == "__main__":
    lab.cycle(exercise)
