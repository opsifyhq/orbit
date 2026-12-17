"""Namespaced traffic checks with an approved Python image and independent receivers."""

import argparse
import json
import re
import secrets
import subprocess as sp
import time
from contextlib import ExitStack

parser = argparse.ArgumentParser(description=__doc__)
for flag in ("context", "namespace", "image"):
    parser.add_argument("--" + flag, required=True)
args = parser.parse_args()
if (
    not args.namespace.strip()
    or not args.context.strip()
    or not re.search("@sha256:[0-9a-f]{64}$", args.image)
):
    parser.error("supply a namespace, context and digest-pinned image")
k = ["kubectl", "--context", args.context, "-n", args.namespace]
release = "orbit-net-" + secrets.token_hex(5)
labels = {"app.kubernetes.io/name": "orbit", "app.kubernetes.io/instance": release}
server = """from http.server import HTTPServer,BaseHTTPRequestHandler
import threading
class H(BaseHTTPRequestHandler):
 def do_GET(self):
  print(self.path,flush=True)
  self.send_response(204)
  self.end_headers()
 def log_message(self,*a): pass
for port in (8080,9090):
 threading.Thread(target=HTTPServer(('0.0.0.0',port),H).serve_forever).start()
"""
client = """import sys, http.client
try:
 c=http.client.HTTPConnection(sys.argv[1],int(sys.argv[2]),timeout=2)
 c.request('GET',sys.argv[3])
 print(c.getresponse().status)
except OSError: print('blocked')
"""


def require(ok, msg):
    if not ok:
        raise RuntimeError(msg)


def run(cmd, data=None):
    r = sp.run(cmd, input=data, capture_output=True, check=False, text=True, timeout=60)
    require(not r.returncode, cmd[0] + " command failed")
    return r.stdout.strip()


def delete(kind, name, uid):
    current = run(k + ["get", kind, name, "-o", "jsonpath={.metadata.uid}"])
    require(current == uid, "resource replaced")
    run(k + ["delete", kind, name, "--timeout=45s"])


def create(doc):
    live = json.loads(run(k + ["create", "-f", "-", "-o", "json"], json.dumps(doc)))
    meta = live["metadata"]
    created[meta["name"]] = meta["uid"]
    cleanup.callback(delete, live["kind"], meta["name"], meta["uid"])
    return meta["name"]


def pod(role, component):
    spec = {
        "automountServiceAccountToken": False,
        "activeDeadlineSeconds": 300,
        "terminationGracePeriodSeconds": 1,
        "securityContext": {
            "runAsUser": 12001,
            "runAsNonRoot": True,
            "seccompProfile": {"type": "RuntimeDefault"},
        },
        "containers": [
            {
                "name": "probe",
                "image": args.image,
                "command": [
                    "python3",
                    "-c",
                    server if role in ("api", "other") else "import time; time.sleep(300)",
                ],
                "resources": {"limits": {"cpu": "100m", "memory": "64Mi"}},
                "securityContext": {
                    "capabilities": {"drop": ["ALL"]},
                    "allowPrivilegeEscalation": False,
                    "readOnlyRootFilesystem": True,
                },
            }
        ],
    }
    name = create(
        {
            "kind": "Pod",
            "apiVersion": "v1",
            "metadata": {
                "name": release + "-" + role,
                "labels": {**labels, "app.kubernetes.io/component": component},
            },
            "spec": spec,
        }
    )
    run(k + ["wait", "--for=condition=Ready", "pod/" + name, "--timeout=45s"])
    return name


def probe(source, destination, port, allowed):
    address = run(k + ["get", "pod", destination, "-o", "jsonpath={.status.podIP}"])
    path = "/" + secrets.token_hex(10)
    response = run(k + ["exec", source, "--", "python3", "-c", client, address, str(port), path])
    seen = path in run(k + ["logs", destination, "--tail=100"])
    require(
        response == ("204" if allowed else "blocked") and seen == allowed,
        "unexpected traffic observation",
    )
    print(
        source.split("-")[-1],
        destination.split("-")[-1],
        port,
        "allowed" if allowed else "denied",
        flush=True,
    )


def policies(update=False):
    chart = "deploy/helm/orbit"
    yaml = run(
        [
            "helm",
            "template",
            release,
            chart,
            "-n",
            args.namespace,
            "--kube-version",
            "1.30.0",
            "-f",
            chart + "/values-offline.example.yaml",
            "--set",
            "postgresql.password=test",
            "-f",
            chart + "/values-namespace.yaml",
            *(
                [
                    "--set-json",
                    "networkPolicy.worker.extraEgress="
                    + json.dumps(
                        [
                            {
                                "to": [
                                    {
                                        "podSelector": {
                                            "matchLabels": {
                                                **labels,
                                                "app.kubernetes.io/component": "other",
                                            }
                                        }
                                    }
                                ],
                                "ports": [{"protocol": "TCP", "port": 8080}],
                            }
                        ]
                    ),
                ]
                if update
                else []
            ),
            "--show-only",
            "templates/networkpolicy.yaml",
        ]
    )
    docs = [
        json.loads(run(k + ["create", "--dry-run=client", "-f", "-", "-o", "json"], document))
        for document in re.split("^---$", yaml, flags=re.MULTILINE)
        if "kind: NetworkPolicy" in document
    ]
    selected = [
        d for d in docs if d["metadata"]["name"] in (release + "-workers", release + "-api")
    ]
    require(len(selected) == 2, "missing worker or API policy")
    for policy in selected:
        require(
            policy["spec"]["podSelector"]["matchLabels"]["app.kubernetes.io/instance"] == release,
            "unscoped policy",
        )
        if update:
            name = policy["metadata"]["name"]
            if name != release + "-workers":
                continue
            live = json.loads(run(k + ["get", "networkpolicy", name, "-o", "json"]))
            require(live["metadata"]["uid"] == created[name], "policy changed")
            live["spec"] = policy["spec"]
            run(k + ["replace", "-f", "-"], json.dumps(live))
        else:
            create(policy)


created = {}
with ExitStack() as cleanup:
    api = pod("api", "api")
    other = pod("other", "other")
    control = pod("control", "control")
    worker = pod("worker", "worker")
    probe(worker, api, 9090, True)
    probe(worker, other, 8080, True)
    policies()
    time.sleep(4)
    for source in [worker, pod("late", "worker-pi")]:
        probe(source, api, 8080, True)
        probe(source, api, 9090, False)
        probe(source, other, 8080, False)
    probe(control, other, 8080, True)
    probe(control, api, 9090, False)
    policies(update=True)
    time.sleep(4)
    probe(worker, other, 8080, True)
    probe(worker, other, 9090, False)
    run(
        k
        + [
            "exec",
            worker,
            "--",
            "python3",
            "-c",
            "import socket; socket.getaddrinfo('kubernetes.default.svc', 443)",
        ]
    )
    print("cluster service DNS resolved")
print("PASS network and cleanup")
