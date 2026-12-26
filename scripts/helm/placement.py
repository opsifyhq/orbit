"""Rehearse placement in an existing namespace with the lifecycle.py arguments."""

import time

import lifecycle as lab
from fixed_release import apply, fixed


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
