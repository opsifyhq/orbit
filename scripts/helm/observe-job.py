"""Read-only, namespace-scoped checks for a known, authorized ORBIT launch."""

import argparse
import json
import subprocess as sp
import time
from uuid import UUID


def check(ok, message):
    if not ok:
        raise SystemExit(message)


def observe(context, namespace, launch, wait):
    check(context.strip() and namespace.strip(), "explicit context and namespace are required")
    name = "orbit-worker-" + launch.hex
    selector = "orbit.launch-id=" + str(launch)
    kubectl = ["kubectl", "--context", context, "-n", namespace, "get"]

    def get(resource, *args, output="json"):
        result = sp.run(
            [*kubectl, resource, *args, "-o", output],
            timeout=30,
            text=True,
            capture_output=True,
            check=False,
        )
        check(result.returncode == 0, "cannot inspect " + resource + " in this namespace")
        return result.stdout.strip()

    def inventory():
        jobs = json.loads(get("jobs", "-l", selector))["items"]
        pods = json.loads(get("pods", "-l", selector))["items"]
        owner = get(
            "secret",
            name + "-env",
            "--ignore-not-found",
            output='jsonpath={.metadata.uid}{"|"}{.metadata.ownerReferences[0].uid}',
        )
        return jobs, pods, owner

    jobs, pods, owner = inventory()
    check(len(jobs) == 1 and len(pods) == 1, "expected one Job and one worker pod before TTL")
    job, pod = jobs[0], pods[0]
    meta = job["metadata"]
    check(meta["name"] == name and meta["namespace"] == namespace, "wrong Job identity")
    check(
        any(
            ref["uid"] == meta["uid"] and ref["kind"] == "Job"
            for ref in pod["metadata"]["ownerReferences"]
        ),
        "wrong pod owner",
    )
    check(owner.partition("|")[2] == meta["uid"], "missing or unrelated environment Secret")
    check(
        job["spec"]["backoffLimit"] == 0 and job["spec"]["activeDeadlineSeconds"] > 0,
        "unexpected retry or deadline",
    )
    ttl = job["spec"].get("ttlSecondsAfterFinished")
    check(ttl and 0 < ttl <= 300, "unexpected Job retention")
    spec = pod["spec"]
    check(spec.get("automountServiceAccountToken") is False, "ambient API token enabled")
    check(spec["serviceAccountName"] == "default", "unexpected worker identity")
    check(
        spec["securityContext"]["runAsNonRoot"]
        and spec["securityContext"]["seccompProfile"]["type"] == "RuntimeDefault",
        "pod security",
    )
    check(
        any(v["name"] == "tmp" and "emptyDir" in v for v in spec["volumes"]),
        "expected per-pod scratch",
    )
    check(
        not any(
            "hostPath" in v or "persistentVolumeClaim" in v or "projected" in v
            for v in spec["volumes"]
        ),
        "unexpected shared volume",
    )
    for container in spec["containers"] + spec.get("initContainers", []):
        security = container["securityContext"]
        check(
            "ALL" in security["capabilities"]["drop"]
            and security["allowPrivilegeEscalation"] is False,
            "container permissions",
        )
        for entry in container.get("env", []):
            ref = entry.get("valueFrom", {}).get("secretKeyRef")
            check(not ref or ref["name"] == name + "-env", "foreign credential reference")
        check(not container.get("envFrom"), "unexpected bulk environment source")
        check(
            all(container["resources"].get("limits", {}).get(key) for key in ["cpu", "memory"]),
            "resource limits absent",
        )
    print("Job, pod, credential owner, isolation and resource checks passed", flush=True)
    if wait:
        deadline = time.monotonic() + wait
        while time.monotonic() < deadline:
            jobs, pods, current = inventory()
            check(not current or current == owner, "Secret ownership changed")
            if not jobs and not pods and not current:
                print("Job, pod and owned Secret removed")
                return
            time.sleep(5)
        raise SystemExit("cleanup not observed in time. Inspect the launch record before retrying")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--context", required=True)
    parser.add_argument("--namespace", required=True)
    parser.add_argument("--launch", type=UUID, required=True)
    parser.add_argument(
        "--wait", type=int, default=0, help="bounded cleanup observation in seconds"
    )
    opts = parser.parse_args()
    check(0 <= opts.wait <= 900, "wait must be between 0 and 900 seconds")
    observe(opts.context, opts.namespace, opts.launch, opts.wait)
