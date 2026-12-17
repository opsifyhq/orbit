#!/usr/bin/env python3
"""Exercise a packaged chart in a new disposable namespace. Requires Python 3.10+."""

import argparse
import base64
import hashlib
import json
import os
import re
import secrets
import select
import signal
import subprocess as sp
import sys
import time
from pathlib import Path
from urllib.request import ProxyHandler, Request, build_opener

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--context", required=True)
parser.add_argument("--package", type=Path, required=True)
parser.add_argument("--case", choices=["repeat", "broken", "interrupt"], required=True)
parser.add_argument("--preloaded", action="store_true")
parser.add_argument("--postgres-image")
parser.add_argument("--nats-image")
args = parser.parse_args()
if not args.context.strip() or not args.package.is_file():
    parser.error("provide a context and chart archive")
ns = "orbit-ci-" + secrets.token_hex(5)
k = ["kubectl", "--context", args.context, "-n", ns]
h = ["helm", "--kube-context", args.context, "-n", ns]
admission = "validatingadmissionpolicies,validatingadmissionpolicybindings"
owner = secrets.token_hex(12)
token = secrets.token_hex(32)
start = time.monotonic()
http = build_opener(ProxyHandler({}))


def report(msg):
    print(f"{time.monotonic() - start:.1f}s {msg}", flush=True)


def check(ok, msg):
    if not ok:
        raise RuntimeError(msg)


def run(cmd, data=None, timeout=90):
    # Never echo command arguments, chart contents or cluster diagnostics.
    r = sp.run(cmd, check=False, input=data, capture_output=True, text=True, timeout=timeout)
    check(r.returncode == 0, f"{Path(cmd[0]).name} command failed ({r.returncode})")
    return r.stdout.strip()


def get(kind):
    return json.loads(run(k + ["get", kind, "-o", "json"]))["items"]


def policies():
    return [x for x in get(admission) if x["metadata"]["name"].startswith(ns + "-")]


def forward(service, port):
    p = sp.Popen(
        k
        + [
            "port-forward",
            "--address=127.0.0.1",
            "svc/" + ns + "-" + service,
            ":" + str(port),
            "--pod-running-timeout=20s",
        ],
        stdout=sp.PIPE,
        stderr=sp.DEVNULL,
        text=True,
    )
    try:
        check(select.select([p.stdout], [], [], 30)[0], "port-forward timeout")
        m = re.search(r"127\.0\.0\.1:(\d+)", p.stdout.readline())
        check(m, "port-forward failed")
        return p, "http://127.0.0.1:" + m[1]
    except BaseException:
        p.terminate()
        p.wait(timeout=10)
        raise


def request(url, data=None):
    req = Request(
        url,
        headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
        data=None if data is None else json.dumps(data).encode(),
    )
    with http.open(req, timeout=10) as res:
        raw = res.read()
        return json.loads(raw) if raw else {}


def verify(marker=None, concurrency=4):
    report("checking deployments, admission, web, migrations and API")
    expected = {"api", "web", "postgresql", "nats", "launcher"}
    if marker:
        expected.add("worker")
    for component in sorted(expected):
        run(k + ["rollout", "status", f"deployment/{ns}-{component}", "--timeout=60s"])
    check(len(policies()) == 6, "missing admission resources")
    if marker:
        spec = json.loads(run(k + ["get", "deployment", ns + "-worker", "-o", "json"]))["spec"]
        env = spec["template"]["spec"]["containers"][0]["env"]
        check(
            any(
                e["name"] == "ORBIT_WORKER_CONCURRENCY" and e.get("value") == str(concurrency)
                for e in env
            ),
            "wrong worker concurrency",
        )
    count = run(
        k
        + [
            "exec",
            "deploy/" + ns + "-postgresql",
            "--",
            "psql",
            "-U",
            "orbit",
            "-Atc",
            "select count(*) from _sqlx_migrations where success",
        ]
    )
    check(int(count) > 0, "missing migrations")
    p, web = forward("web", 80)
    try:
        with http.open(web, timeout=15) as page:
            check(page.status == 200 and b"<html" in page.read(), "web unavailable")
    finally:
        p.terminate()
        p.wait(timeout=10)
    p, api = forward("api", 8080)
    try:
        check(request(api + "/readyz")["status"] == "ready", "API not ready")
        root = api + "/api/v1"
        agents = root + "/agents"
        if marker is None:
            agent = request(
                agents,
                {
                    "apiVersion": "orbit.io/v1",
                    "kind": "Agent",
                    "metadata": {"name": ns},
                    "spec": {
                        "model": {"management": "harness"},
                        "instructions": {"system": "Observe."},
                        "connectors": [],
                        "triggers": [],
                        "autonomy": {"level": 1},
                        "resources": {"timeoutSeconds": 60, "maxConcurrentExecutions": 1},
                    },
                },
            )
            request(agents + "/" + agent["id"] + "/activate", {})
            issued = request(root + "/worker-tokens", {"name": ns, "harnesses": ["mock"]})
            return agent["id"], issued["token"]
        url = agents + "/" + marker
        check(request(url)["id"] == marker, "marker lost")
        task = secrets.token_hex(12)
        execution = request(url + "/executions", {"task": task, "harness": "mock"})
        for _ in range(60):
            time.sleep(1)
            result = request(root + "/executions/" + execution["id"])
            if result["status"] == "succeeded":
                output = result["output"]
                check(
                    output["task"] == task
                    and output["harness"] == "mock"
                    and output["summary"]
                    == f"Mock harness processed {len(task)} characters of input for agent '{ns}'.",
                    "unexpected worker output",
                )
                report("persisted marker and exact mock output verified")
                return
        raise RuntimeError("no successful execution")
    finally:
        p.terminate()
        p.wait(timeout=10)


def exercise():
    values = {
        "auth": {"dev": {"allowAnonymous": False, "token": token}},
        "ingress": {"enabled": False},
        "platform": {"seedDemo": False},
        "postgresql": {"password": secrets.token_hex(16)},
    }
    values["secrets"] = {"masterKey": base64.b64encode(secrets.token_bytes(32)).decode()}
    if args.preloaded:
        values["imagePullPolicy"] = "Never"
    for component, image in [("postgresql", args.postgres_image), ("nats", args.nats_image)]:
        if image:
            values.setdefault(component, {})["image"] = image
    if args.case == "broken":
        values.update(imagePullPolicy="Never", api={"image": "intentionally-missing-" + ns})

    def apply(verb, timeout=240):
        report(verb)
        cmd = h + [
            verb,
            ns,
            str(args.package.resolve()),
            "--wait",
            "--timeout",
            f"{timeout}s",
            "-f",
            "-",
        ]
        run(cmd, json.dumps(values), timeout + 60)

    if args.case == "broken":
        try:
            apply("install", 45)
        except RuntimeError:
            reasons = [
                c.get("state", {}).get("waiting", {}).get("reason")
                for pod in get("pod")
                for c in pod["status"].get("containerStatuses", [])
                if c["name"] == "api"
            ]
            check("ErrImageNeverPull" in reasons, "expected missing image was not observed")
            report("expected unavailable image observed")
            return
        raise RuntimeError("broken installation succeeded")
    apply("install")
    if args.case == "interrupt":
        global injected
        injected = True
        report("injecting SIGTERM")
        os.kill(os.getpid(), signal.SIGTERM)
    marker, issued = verify()
    values["worker"] = {"enabled": True, "token": issued}
    apply("upgrade")
    verify(marker)
    apply("upgrade")
    verify(marker)
    values["worker"]["concurrency"] = 2
    apply("upgrade")
    verify(marker, 2)


def cycle():
    check(not policies(), "admission name collision")
    doc = {
        "apiVersion": "v1",
        "kind": "Namespace",
        "metadata": {"name": ns, "labels": {"orbit-test-owner": owner}},
    }
    uid = json.loads(run(k + ["create", "-f", "-", "-o", "json"], json.dumps(doc)))["metadata"][
        "uid"
    ]
    try:
        exercise()
    except BaseException:
        for pod in get("pods")[:10]:
            report("pod phase " + pod["status"]["phase"])
        raise
    finally:
        meta = json.loads(run(k + ["get", "namespace", ns, "-o", "json"]))["metadata"]
        check(
            meta["uid"] == uid and meta["labels"]["orbit-test-owner"] == owner,
            "namespace ownership changed",
        )
        report("uninstall")
        run(h + ["uninstall", ns, "--ignore-not-found", "--wait", "--timeout", "120s"], timeout=150)
        leftovers = get("deploy,svc,job,pvc,role,rolebinding,networkpolicy,ingress,pdb")
        leftovers.extend(
            x for x in get("secret,serviceaccount") if x["metadata"]["name"].startswith(ns)
        )
        check(not leftovers and not policies(), "release objects remain")
        run(k + ["delete", "namespace", ns, "--timeout=120s"], timeout=150)
        for _ in range(60):
            if not any(x["spec"].get("claimRef", {}).get("namespace") == ns for x in get("pv")):
                break
            time.sleep(1)
        else:
            raise RuntimeError("volume reclamation did not complete")
        report("cleanup verified")


class Interrupted(Exception):
    pass


def interrupt(signum, frame):
    raise Interrupted()


if __name__ == "__main__":
    injected = False
    signal.signal(signal.SIGTERM, interrupt)
    signal.signal(signal.SIGINT, interrupt)
    try:
        report("package sha256 " + hashlib.sha256(args.package.read_bytes()).hexdigest())
        report(
            run(["helm", "version", "--short"])
            + " Kubernetes "
            + json.loads(run(k + ["version", "-o", "json"]))["serverVersion"]["gitVersion"]
        )
        cycle()
        if args.case == "repeat":
            cycle()
        check(args.case != "interrupt", "signal not observed")
    except Interrupted:
        if not injected:
            sys.exit(130)
        report("interruption observed")
    except (RuntimeError, ValueError, OSError, sp.SubprocessError, KeyError, TypeError) as e:
        sys.exit(str(e) if isinstance(e, RuntimeError) else type(e).__name__)
    report("PASS " + args.case)
