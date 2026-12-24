"""Namespace-only readiness drill. Never runs an agent or issues a restart."""

import argparse
import json
import re
import secrets
import subprocess
import time

POLICY = dict(
    version=1,
    sample=5,
    detect=30,
    verify=45,
    cooldown=300,
    deadline=180,
    max_model_calls=6,
    max_restarts=1,
)
MODES = ("healthy", "transient", "recoverable", "persistent")


def fault(mode, started, now, onset):
    """Reference signal for the independent, virtual-clock tests."""
    if now < onset:
        return False
    return {
        "healthy": False,
        "transient": now < onset + 10,
        "recoverable": started < onset,
        "persistent": True,
    }[mode]


def deployment(name, image, mode, onset):
    if mode not in MODES or not re.fullmatch(
        r"[a-z0-9./:_-]+@sha256:[a-f0-9]{64}", image
    ):
        raise ValueError("use a pinned fixture image and a supported mode")
    # Keep the fault in the container. A probe cannot reset it. Replacement
    # after onset clears the original fault but never fixes a bad configuration.
    command = """set -eu
start=$(date +%s)
while :; do
  now=$(date +%s)
  bad=0
  if [ "$now" -ge "$ONSET" ]; then
    case "$MODE" in
      transient) [ "$now" -ge "$((ONSET+10))" ] || bad=1 ;;
      recoverable) [ "$start" -ge "$ONSET" ] || bad=1 ;;
      persistent) bad=1 ;;
    esac
  fi
  if [ "$bad" = 1 ]; then
    if [ -f /state/ready ]; then echo "readiness check failed"; fi
    rm -f /state/ready
  else
    touch /state/ready
  fi
  sleep 1
done"""
    labels = {"orbit.io/incident-trial": name}
    container = dict(
        name="probe",
        image=image,
        command=["/bin/sh", "-c", command],
        env=[dict(name="MODE", value=mode), dict(name="ONSET", value=str(onset))],
        readinessProbe={
            "exec": {"command": ["test", "-f", "/state/ready"]},
            "periodSeconds": 2,
            "timeoutSeconds": 3,
            "failureThreshold": 2,
        },
        securityContext=dict(
            readOnlyRootFilesystem=True,
            allowPrivilegeEscalation=False,
            capabilities={"drop": ["ALL"]},
        ),
        resources={
            "requests": {"cpu": "10m", "memory": "16Mi"},
            "limits": {"cpu": "100m", "memory": "64Mi"},
        },
        volumeMounts=[dict(name="state", mountPath="/state")],
    )
    pod = dict(
        automountServiceAccountToken=False,
        securityContext=dict(
            runAsNonRoot=True,
            runAsUser=10001,
            fsGroup=10001,
            seccompProfile=dict(type="RuntimeDefault"),
        ),
        terminationGracePeriodSeconds=2,
        containers=[container],
        volumes=[dict(name="state", emptyDir={"sizeLimit": "1Mi"})],
    )
    return dict(
        apiVersion="apps/v1",
        kind="Deployment",
        metadata=dict(name=name, labels=labels),
        spec=dict(
            replicas=2,
            selector=dict(matchLabels=labels),
            template=dict(metadata=dict(labels=labels), spec=pod),
        ),
    )


def require(ok, message):
    if not ok:
        raise ValueError(message)


def score(mode, samples, effects, supervised=False):
    """Compare independent observations. A missing counter is never zero."""
    require(mode in MODES and len(samples) >= 2, "incomplete trial")
    first = samples[0]
    require(
        first["available"] == 2 and first["uid"] and first["revision"], "no baseline"
    )
    require(first["uid"] != first["sibling"] and first["sibling"], "no sibling")
    previous = first["at"]
    down = recovered = None
    detected = False
    for row in samples:
        at = row["at"]
        require(
            row is first or 0 < at - previous <= POLICY["sample"], "observation gap"
        )
        previous = at
        require(
            row["uid"] == first["uid"]
            and row["sibling"] == first["sibling"]
            and row["siblingAvailable"] == 2,
            "target or sibling changed",
        )
        require(row["available"] in (0, 1, 2), "unknown availability")
        if row["available"] < 2:
            down = at if down is None else down
            detected |= at - down >= POLICY["detect"]
            recovered = None
        else:
            down = None
            if (
                row["generation"] > first["generation"]
                and row["revision"] != first["revision"]
                and row["observedGeneration"] == row["generation"]
            ):
                recovered = at if recovered is None else recovered
            else:
                recovered = None
    incident = mode in ("recoverable", "persistent")
    require(
        previous - first["at"] >= POLICY["detect"] and detected == incident,
        "wrong signal",
    )
    require(
        any(r["available"] < 2 for r in samples) == (mode != "healthy"), "fault missing"
    )
    action = supervised and incident
    success = action and mode == "recoverable"
    for key, count in dict(
        incidents=int(incident),
        dispatches=int(incident),
        approvals=int(action),
        accepted=int(action),
        notifications=int(incident) + int(success),
    ).items():
        ids = effects[key]
        require(
            isinstance(ids, list)
            and all(isinstance(x, str) and x for x in ids)
            and len(ids) == len(set(ids)) == count,
            "unexpected " + key,
        )
    require(type(effects["calls"]) is int, "invalid model count")
    require(
        int(incident)
        <= effects["calls"]
        <= (POLICY["max_model_calls"] if incident else 0),
        "model budget",
    )
    if action:
        require(
            samples[-1]["generation"] == first["generation"] + 1, "wrong mutation count"
        )
        require(
            (recovered is not None and previous - recovered >= POLICY["verify"])
            == success,
            "health not proved",
        )
    else:
        require(
            all(r["generation"] == first["generation"] for r in samples),
            "unexpected mutation",
        )
    require(
        effects["result"]
        == (
            "recovered"
            if success
            else "escalated"
            if action
            else "reported"
            if incident
            else "quiet"
        ),
        "wrong disposition",
    )


def check_owner(obj, name, uid):
    meta = obj["metadata"]
    require(
        uid
        and meta["uid"] == uid
        and meta["name"] == name
        and meta["labels"]["orbit.io/incident-trial"] == name,
        "ownership changed",
    )


def run(args):
    require(
        args.disposable
        and re.fullmatch(r"[a-z0-9][a-z0-9-]*", args.namespace)
        and args.namespace not in {"default", "kube-system"},
        "dedicated namespace required",
    )
    base = [
        "kubectl",
        "--kubeconfig",
        args.kubeconfig,
        "--context",
        args.context,
        "-n",
        args.namespace,
        "--request-timeout=12s",
    ]

    def kube(*argv, data=None):
        proc = subprocess.run(
            [*base, *argv],
            input=json.dumps(data) if data else None,
            capture_output=True,
            text=True,
            timeout=20,
            check=False,
        )
        require(proc.returncode == 0, "namespace operation failed: " + argv[0])
        return json.loads(proc.stdout)

    require(
        not kube(
            "get",
            "deployments,jobs,pods,statefulsets,daemonsets,cronjobs,replicasets",
            "-o",
            "json",
        )["items"],
        "active or unowned workload",
    )
    prefix = "incident-" + secrets.token_hex(6)
    owned = {}
    onset = int(time.time()) + 60
    try:
        for name, mode in [(prefix, args.mode), (prefix + "-control", "healthy")]:
            obj = kube(
                "create",
                "-f",
                "-",
                "-o",
                "json",
                data=deployment(name, args.image, mode, onset),
            )
            owned[name] = obj["metadata"]["uid"]
        baseline = observed = False
        while time.time() < onset + 60:
            rows = []
            for name, uid in owned.items():
                obj = kube("get", "deployment", name, "-o", "json")
                check_owner(obj, name, uid)
                meta, status = obj["metadata"], obj.get("status", {})
                rows.append(
                    dict(
                        uid=uid,
                        generation=meta["generation"],
                        observedGeneration=status.get("observedGeneration"),
                        revision=meta["annotations"].get(
                            "deployment.kubernetes.io/revision"
                        ),
                        available=status.get("availableReplicas", 0),
                    )
                )
            elapsed = int(time.time()) - onset
            if not baseline:
                require(elapsed < 0, "no healthy baseline")
                baseline = all(r["available"] == 2 for r in rows)
            if baseline:
                require(rows[1]["available"] == 2, "sibling degraded")
                observed |= rows[0]["available"] < 2
                print(
                    json.dumps(
                        dict(
                            **rows[0],
                            at=elapsed,
                            sibling=rows[1]["uid"],
                            siblingAvailable=rows[1]["available"],
                        )
                    ),
                    flush=True,
                )
            time.sleep(2)
        require(
            observed == (args.mode != "healthy")
            and (rows[0]["available"] < 2)
            == (args.mode in ("recoverable", "persistent")),
            "unexpected readiness",
        )
    finally:
        failures = 0
        for name, uid in owned.items():
            try:
                check_owner(kube("get", "deployment", name, "-o", "json"), name, uid)
                kube(
                    "delete",
                    "--raw",
                    f"/apis/apps/v1/namespaces/{args.namespace}/deployments/{name}",
                    "-f",
                    "-",
                    data=dict(
                        apiVersion="v1",
                        kind="DeleteOptions",
                        preconditions=dict(uid=uid),
                        propagationPolicy="Foreground",
                    ),
                )
            except (ValueError, KeyError, subprocess.SubprocessError):
                failures += 1
        require(not failures, "cleanup incomplete, check recorded UIDs")
        for _ in range(45):
            remaining = kube(
                "get",
                "deployments,replicasets,pods",
                "-l",
                f"orbit.io/incident-trial in ({prefix},{prefix}-control)",
                "-o",
                "json",
            )["items"]
            if not remaining:
                break
            time.sleep(1)
        require(not remaining, "fixture objects remain")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("kubeconfig", "context", "namespace", "image"):
        parser.add_argument("--" + key, required=True)
    parser.add_argument("--mode", choices=MODES, required=True)
    parser.add_argument("--disposable", action="store_true")
    run(parser.parse_args())
