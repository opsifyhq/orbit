"""Rehearse placement in an existing namespace with the lifecycle.py arguments."""

import base64
import json
import secrets
import time

import lifecycle as lab


def fixed():
    values = {
        "namespaceOnly": True,
        "auth": {"dev": {"allowAnonymous": False, "token": lab.token}},
        "ingress": {"enabled": False},
        "platform": {"seedDemo": False, "seedWorkerProfile": False},
        "launcher": {"enabled": False, "admissionPolicy": {"enabled": False}},
        "postgresql": {"password": secrets.token_hex(16)},
        "secrets": {"masterKey": base64.b64encode(secrets.token_bytes(32)).decode()},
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


def apply(verb, values, wait=True):
    lab.preflight(values)
    cmd = lab.h + [verb, lab.ns, str(lab.args.package), "-f", "-"]
    lab.run(cmd + (["--wait"] if wait else []), json.dumps(values), 340)


def exercise():
    values = fixed()
    impossible = {"example.org/unavailable": lab.ns}
    values["nodeSelector"] = impossible
    apply("install", values, False)
    for _ in range(60):
        pods = lab.get("pods")
        if len(pods) == 4 and all(
            any(
                c.get("reason") == "Unschedulable"
                and "selector" in c.get("message", "").lower()
                for c in pod["status"].get("conditions", [])
            )
            for pod in pods
        ):
            break
        time.sleep(1)
    else:
        raise RuntimeError("expected an unsatisfiable selector on each pod")
    lab.check(all(not p["spec"].get("nodeName") for p in pods), "unexpected assignment")
    lab.report("four unscheduled pods, no fallback")
    values["nodeSelector"] = {"kubernetes.io/os": "linux"}
    apply("upgrade", values)
    marker, issued = lab.verify()
    before = {p["metadata"]["uid"] for p in lab.get("pvc")}
    values["worker"] = {"enabled": True, "token": issued}
    values["tolerations"] = [{"key": "example.org/fixture", "operator": "Exists"}]
    apply("upgrade", values)
    lab.verify(marker)
    lab.check(
        before and before == {p["metadata"]["uid"] for p in lab.get("pvc")},
        "claim changed",
    )
    pods = [p for p in lab.get("pods") if "deletionTimestamp" not in p["metadata"]]
    lab.check(len(pods) == 5, "unexpected final pod count")
    for p in pods:
        spec = p["spec"]
        lab.check(
            spec.get("nodeName")
            and spec["nodeSelector"]["kubernetes.io/os"] == "linux",
            "selector lost",
        )
        lab.check(
            any(t.get("key") == "example.org/fixture" for t in spec["tolerations"]),
            "missing toleration",
        )
    lab.report("five admitted pods, upgraded tolerations and original claims verified")


if __name__ == "__main__":
    lab.cycle(exercise)
