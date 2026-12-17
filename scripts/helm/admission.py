"""Verify release and administrator ownership on disposable Kubernetes 1.30+."""

import argparse
import json
import re
import secrets
import subprocess as sp
import time
from contextlib import ExitStack, contextmanager
from copy import deepcopy

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--context", required=True)
args = parser.parse_args()
if not args.context.strip():
    parser.error("context is required")
k = ["kubectl", "--context", args.context]
chart = "deploy/helm/orbit"
prefix = "orbit-policy-" + secrets.token_hex(19)
release = "orbit-check"
policy_types = "validatingadmissionpolicies,validatingadmissionpolicybindings"
settings = [
    "--set",
    "ingress.enabled=false,imagePullPolicy=Never,api.replicas=0,web.replicas=0",
    "--set",
    "postgresql.enabled=false,externalDatabase.enabled=true,externalDatabase.existingSecret=db",
    "--set",
    "nats.enabled=false,externalNats.enabled=true,externalNats.url=nats://example.invalid:4222",
    "--set",
    "launcher.image=unused-for-admission,images.allowedPrefixes[0]=registry.example.org/orbit/",
]


def require(ok, msg):
    if not ok:
        raise RuntimeError(msg)


def run(cmd, data=None, denied=None):
    r = sp.run(cmd, input=data, text=True, capture_output=True, timeout=100, check=False)
    if denied:
        require(r.returncode != 0 and denied in r.stderr, "expected refusal: " + denied)
    else:
        require(r.returncode == 0, f"{cmd[0]} {cmd[1]} failed")
    return r.stdout


def probe(ns):
    actor = f"system:serviceaccount:{ns}:{release}-launcher"
    client = [*k, "-n", ns, "--as", actor]
    run(client + ["get", "secrets"], denied="forbidden")
    run(client + ["get", "pods"])
    run(client + ["get", "pods", "-n", "default"], denied="forbidden")
    run(
        [*k, "-n", ns, "--as", f"system:serviceaccount:{ns}:{release}", "get", "pods"],
        denied="forbidden",
    )
    name = "orbit-worker-" + secrets.token_hex(16)
    container = {
        "name": "worker",
        "image": "registry.example.org/orbit/worker:test",
        "securityContext": {"allowPrivilegeEscalation": False, "capabilities": {"drop": ["ALL"]}},
    }
    spec = {
        "automountServiceAccountToken": False,
        "restartPolicy": "Never",
        "securityContext": {"runAsNonRoot": True, "seccompProfile": {"type": "RuntimeDefault"}},
        "containers": [container],
    }
    job = {
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {"name": name},
        "spec": {"suspend": True, "template": {"spec": spec}},
    }
    submit = [*client, "create", "--dry-run=server", "-f", "-"]
    run(submit, json.dumps(job))
    for override, reason in [
        ({"image": "outside.example.org/worker:test"}, "worker images must come from"),
        ({"envFrom": [{"secretRef": {"name": "unrelated"}}]}, "may not load a Secret"),
        ({"securityContext": {"privileged": True}}, "privileged containers"),
    ]:
        bad = deepcopy(job)
        bad["spec"]["template"]["spec"]["containers"][0].update(override)
        run(submit, json.dumps(bad), denied=reason)
    require(not run(client + ["get", "jobs", "-o", "name"]).strip(), "unexpected workload")
    print(
        "verified launcher and application permissions, allowed Job and three specific denials",
        flush=True,
    )


def inventory(ns):
    objects = json.loads(run(k + ["get", policy_types, "-o", "json"]))["items"]
    return {
        x["metadata"]["uid"]
        for x in objects
        if x["metadata"]["name"].startswith(ns[:37]) and ns in json.dumps(x["spec"])
    }


@contextmanager
def install(ns, admin):
    client = [*k, "-n", ns]
    identity = f"system:serviceaccount:{ns}:installer"
    helm = ["helm", "--kube-context", args.context, "-n", ns]
    argv = [
        "helm",
        "template",
        release,
        chart,
        "-n",
        ns,
        *settings,
        "--show-only",
        "templates/launcher-admission.yaml",
    ]
    run(argv + ["--kube-version", "1.29.0"], denied="ValidatingAdmissionPolicy")
    manifests = run(argv + ["--kube-version", "1.30.0"])
    names = set(re.findall(r"^  name: (.+)$", manifests, re.MULTILINE))
    require(len(names) == 3, "missing admission prerequisites")
    existing = json.loads(run(k + ["get", policy_types, "-o", "json"]))["items"]
    require(not any(x["metadata"]["name"] in names for x in existing), "policy collision")
    doc = {"apiVersion": "v1", "kind": "Namespace", "metadata": {"name": ns}}
    uid = json.loads(run(k + ["create", "-f", "-", "-o", "json"], json.dumps(doc)))["metadata"][
        "uid"
    ]
    options = list(settings)
    owned = False
    try:
        if admin:
            run(client + ["create", "serviceaccount", "installer"])
            run(
                client
                + [
                    "create",
                    "rolebinding",
                    "installer",
                    "--clusterrole=admin",
                    "--serviceaccount=" + ns + ":installer",
                ]
            )
            run(
                client + ["--as", identity, "create", "--dry-run=server", "-f", "-"],
                manifests,
                denied="forbidden",
            )
            run(client + ["create", "-f", "-"], manifests)
            owned = True
            options += ["--set", "launcher.admissionPolicy.enabled=false"]
            helm += ["--kube-as-user", identity]
        run(helm + ["install", release, chart, *options])
        before = inventory(ns)
        require(len(before) == 6, "missing admission objects")
        for attempt in range(10):
            try:
                probe(ns)
                break
            except RuntimeError:
                if attempt == 9:
                    raise
                time.sleep(1)
        run(helm + ["upgrade", release, chart, *options])
        require(before == inventory(ns), "policy identities changed on upgrade")
        yield
    finally:
        meta = json.loads(run(k + ["get", "namespace", ns, "-o", "json"]))["metadata"]
        require(meta["uid"] == uid, "namespace identity changed")
        run(helm + ["uninstall", release, "--ignore-not-found", "--timeout", "60s"])
        if owned:
            require(len(inventory(ns)) == 6, "administrator objects unexpectedly removed")
            run(client + ["delete", "-f", "-"], manifests)
        run(k + ["delete", "namespace", ns, "--timeout=80s"])
        require(not inventory(ns), "admission objects left behind")


with ExitStack() as stack:
    first = prefix + "-a"
    stack.enter_context(install(first, True))
    before = inventory(first)
    with install(prefix + "-b", False):
        require(before == inventory(first), "cross-release change")
    require(before == inventory(first), "cross-release removal")
    probe(first)
print("PASS release and administrator ownership, independent upgrades and cleanup")
