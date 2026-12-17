"""Disrupt only the web Deployment owned by this disposable release."""

import lifecycle as lab
from fixed_release import apply, fixed


def exercise():
    values = fixed()
    values["releaseTest"] = {"enabled": True}
    apply("install", values)
    test = lab.h + ["test", lab.ns, "--timeout", "90s"]
    web = "deploy/" + lab.ns + "-web"
    lab.run(test, timeout=110)
    lab.run(lab.k + ["scale", web, "--replicas=0"])
    lab.run(lab.k + ["rollout", "status", web, "--timeout=60s"])
    result = lab.sp.run(test, capture_output=True, timeout=110)
    lab.check(
        result.returncode != 0 and b"failed" in result.stderr.lower(),
        "expected failed hook",
    )
    lab.check(
        not any(
            p["metadata"]["labels"].get("app.kubernetes.io/component") == "release-test"
            for p in lab.get("pods")
        ),
        "failed hook remains",
    )
    lab.report("unavailable web failed and hook removed")
    lab.run(lab.k + ["scale", web, "--replicas=1"])
    lab.run(lab.k + ["rollout", "status", web, "--timeout=60s"])
    lab.run(test, timeout=110)
    lab.report("repair passed")


if __name__ == "__main__":
    lab.cycle(exercise)
