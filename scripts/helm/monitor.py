"""Scrape a disposable release without printing metrics or credentials."""

import json
import secrets
import time
from urllib.request import Request
from urllib.error import HTTPError

import lifecycle as lab
from fixed_release import apply, fixed


def scrape(url, token, expected):
    headers = {"Authorization": "Bearer " + token} if token else {}
    try:
        with lab.http.open(Request(url, headers=headers), timeout=10) as response:
            lab.check(response.status == expected, "unexpected access")
            body = response.read().decode()
            lab.check(
                "orbit_" in body and token not in body and lab.token not in body,
                "unexpected metrics",
            )
    except HTTPError as error:
        error.close()
        lab.check(error.code == expected, "unexpected metrics response")


def exercise():
    values = fixed()
    name = lab.ns + "-scrape"
    token = secrets.token_hex(32)
    secret = {
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {"name": name},
        "stringData": {"token": token},
    }
    uid = json.loads(
        lab.run(lab.k + ["create", "-f", "-", "-o", "json"], json.dumps(secret))
    )["metadata"]["uid"]
    try:
        values["monitoring"] = {"port": 9090, "token": {"existingSecret": name}}
        apply("install", values)
        agent, issued = lab.verify()
        values["worker"] = {"enabled": True, "token": issued}
        apply("upgrade", values)
        lab.verify(agent)
        proc, base = lab.forward("api", 9090)
        try:
            for candidate, status in [
                ("", 401),
                (secrets.token_hex(32), 401),
                (token, 200),
            ]:
                scrape(base + "/metrics", candidate, status)
        finally:
            proc.terminate()
            proc.wait(timeout=10)
        code = lab.run(
            lab.k
            + [
                "exec",
                "deploy/" + lab.ns + "-worker",
                "--",
                "curl",
                "--noproxy",
                "*",
                "-s",
                "--max-time",
                "5",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
                f"http://{lab.ns}-api:9090/metrics",
            ]
        )
        lab.check(code == "401", "missing worker denial")
        lab.report("authorized scrape passed, missing, wrong and worker tokens refused")
        db = "deployment/" + lab.ns + "-postgresql"
        proc, base = lab.forward("api", 8080)
        try:
            lab.run(lab.k + ["scale", db, "--replicas=0"])
            for _ in range(30):
                time.sleep(1)
                try:
                    lab.http.open(base + "/readyz", timeout=40).close()
                except HTTPError as error:
                    payload = error.read()
                    lab.check(
                        error.code == 503
                        and json.loads(payload)["checks"]["database"] == "unavailable"
                        and token.encode() not in payload,
                        "unexpected readiness",
                    )
                    break
            else:
                raise RuntimeError("no readiness failure")
            lab.check(
                lab.request(base + "/healthz")["status"] == "ok", "liveness failed"
            )
            lab.report("database outage independently detected, liveness retained")
        finally:
            proc.terminate()
            proc.wait(timeout=10)
            lab.run(lab.k + ["scale", db, "--replicas=1"])
        for component in ("postgresql", "api"):
            lab.run(
                lab.k
                + [
                    "rollout",
                    "status",
                    "deployment/" + lab.ns + "-" + component,
                    "--timeout=80s",
                ]
            )
        lab.verify(agent)
    finally:
        current = lab.run(
            lab.k + ["get", "secret", name, "-o", "jsonpath={.metadata.uid}"]
        )
        lab.check(current == uid, "scrape credential ownership changed")
        lab.run(lab.k + ["delete", "secret", name])


if __name__ == "__main__":
    lab.cycle(exercise)
