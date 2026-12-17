"""Evict a single owned API pod via policy/v1. Requires pods/eviction create."""

import json
import re
import threading
import time

import lifecycle as lab
from fixed_release import apply, fixed


def budget():
    for _ in range(90):
        rows = lab.get("pdb")
        if len(rows) == 1:
            status = rows[0].get("status", {})
            if (
                status.get("currentHealthy") == 2
                and status.get("disruptionsAllowed") == 1
            ):
                return
        time.sleep(1)
    raise RuntimeError("expected two healthy APIs and one allowed disruption")


def sample(stop, counts):
    while not stop.is_set():
        # Use the web proxy to reach the API Service. Direct API forwarding pins a single pod.
        try:
            lab.run(
                lab.k
                + [
                    "exec",
                    "deploy/" + lab.ns + "-web",
                    "--",
                    "node",
                    "-e",
                    "fetch('http://'+process.env.HOSTNAME+':3000/api/v1/agents',{signal:AbortSignal.timeout(2000)}).then(r=>process.exit(r.ok?0:1))",
                ],
                timeout=8,
            )
            counts.append(True)
        except Exception:
            counts.append(False)
        stop.wait(0.25)


def exercise():
    lab.check(re.fullmatch(r"[a-z0-9-]+", lab.args.namespace), "invalid namespace")
    values = fixed()
    values["api"] = {
        "replicas": 2,
        "podDisruptionBudget": {"enabled": True, "minAvailable": 1},
    }
    apply("install", values)
    budget()
    agent, issued = lab.verify()
    values["worker"] = {"enabled": True, "token": issued}
    apply("upgrade", values)
    lab.verify(agent)
    budget()
    api = [
        p
        for p in lab.get("pods")
        if p["metadata"]["labels"]["app.kubernetes.io/component"] == "api"
        and "deletionTimestamp" not in p["metadata"]
    ]
    lab.check(len(api) == 2, "wrong replica count")
    meta = api[0]["metadata"]
    name = meta["name"]
    lab.check(name.startswith(lab.ns + "-api-"), "unexpected pod name")
    stop = threading.Event()
    counts = []
    thread = threading.Thread(target=sample, args=(stop, counts))
    thread.start()
    try:
        for _ in range(40):
            if counts:
                break
            time.sleep(0.2)
        lab.check(counts and counts[-1], "no baseline response")
        start = time.monotonic()
        eviction = {
            "apiVersion": "policy/v1",
            "kind": "Eviction",
            "metadata": {"name": name, "namespace": lab.args.namespace},
            "deleteOptions": {"preconditions": {"uid": meta["uid"]}},
        }
        lab.run(
            lab.k
            + [
                "create",
                "--raw",
                f"/api/v1/namespaces/{lab.args.namespace}/pods/{name}/eviction",
                "-f",
                "-",
            ],
            json.dumps(eviction),
        )
        for _ in range(60):
            if not any(p["metadata"]["uid"] == meta["uid"] for p in lab.get("pods")):
                break
            time.sleep(1)
        else:
            raise RuntimeError("evicted pod still present")
        budget()
        lab.report(f"replacement in {time.monotonic() - start:.1f}s")
        values["api"]["trustedProxies"] = "127.0.0.1/32"
        apply("upgrade", values)
        budget()
        lab.verify(agent)
    finally:
        stop.set()
        thread.join()
    lab.report(f"samples={len(counts)} failed={counts.count(False)}")
    lab.check(len(counts) >= 2 and all(counts), "service interruption detected")


if __name__ == "__main__":
    lab.cycle(exercise)
    lab.check(not lab.get("pdb"), "budget remains")
