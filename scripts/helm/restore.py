"""Rehearse recovery of synthetic data only. No user-supplied dump or existing release."""

import hashlib
import secrets
import subprocess as sp
import time
from contextlib import contextmanager

import lifecycle as lab
from fixed_release import apply, fixed


def postgres(command, data=None, success=True):
    pods = [
        p
        for p in lab.get("pods")
        if p["metadata"]["labels"]["app.kubernetes.io/component"] == "postgresql"
    ]
    lab.check(
        len(pods) == 1
        and pods[0]["metadata"]["name"].startswith(lab.ns + "-postgresql-"),
        "unexpected database",
    )
    cmd = lab.k + ["exec", "-i", pods[0]["metadata"]["name"], "--"] + command
    result = sp.run(cmd, input=data or b"", capture_output=True, timeout=100)
    lab.check((result.returncode == 0) == success, "unexpected database command status")
    return result.stdout


def sql(query, db="orbit"):
    return postgres(
        ["psql", "-X", "-qAt", "-U", "orbit", "-d", db, "-v", "ON_ERROR_STOP=1"],
        query.encode(),
    ).strip()


def scale(component, count):
    name = "deploy/" + lab.ns + "-" + component
    lab.run(lab.k + ["scale", name, "--replicas=" + str(count)])
    lab.run(lab.k + ["rollout", "status", name, "--timeout=80s"])
    if not count:
        for _ in range(60):
            if not any(
                p["metadata"]["labels"]["app.kubernetes.io/component"] == component
                for p in lab.get("pods")
            ):
                return
            time.sleep(1)
        raise RuntimeError("workload still present")


@contextmanager
def separate_release():
    old = lab.ns, lab.selector, lab.token
    lab.ns = "orbit-ci-" + secrets.token_hex(5)
    lab.selector = "app.kubernetes.io/instance=" + lab.ns
    lab.token = secrets.token_hex(32)
    try:
        yield
    finally:
        lab.ns, lab.selector, lab.token = old


def recovery():
    values = fixed()
    saved = {}

    def snapshot():
        apply("install", values)
        agent, issued = lab.verify()
        values["worker"] = {"enabled": True, "token": issued}
        apply("upgrade", values)
        lab.verify(agent)
        scale("worker", 0)
        scale("api", 0)
        lab.check(
            sql("SELECT count(*) FROM executions WHERE status!='succeeded'") == b"0",
            "outstanding work",
        )
        dump = postgres(
            ["pg_dump", "-Fc", "-U", "orbit", "-d", "orbit", "--no-owner", "--no-acl"]
        )
        postgres(["pg_restore", "--list"], dump)
        saved.update(
            agent=agent,
            dump=dump,
            digest=hashlib.sha256(dump).digest(),
            key=hashlib.sha256(values["secrets"]["masterKey"].encode()).digest(),
            ledger=sql(
                "SELECT version FROM _sqlx_migrations WHERE success ORDER BY version"
            ),
            claims={o["metadata"]["uid"] for o in lab.get("pvc")},
        )
        lab.check(len(saved["claims"]) == 2, "expected two disposable claims")
        lab.report("quiesced, one verified effect, backup catalog checked")

    def fresh():
        base = fixed()
        wrong = base["secrets"]["masterKey"]
        base["secrets"] = values["secrets"]
        apply("install", base)
        claims = {o["metadata"]["uid"] for o in lab.get("pvc")}
        lab.check(
            len(claims) == 2 and claims.isdisjoint(saved["claims"]),
            "unexpected claim reuse",
        )
        lab.check(
            sql("SELECT count(*) FROM executions") == b"0",
            "fresh install inherited state",
        )
        scale("api", 0)
        lab.report("same-name clean install has fresh claims and empty history")

        def compatible(key, data, ledger):
            return bool(
                key
                and hashlib.sha256(key.encode()).digest() == saved["key"]
                and hashlib.sha256(data).digest() == saved["digest"]
                and ledger == saved["ledger"]
            )

        key = values["secrets"]["masterKey"]
        data = saved["dump"]
        ledger = sql(
            "SELECT version FROM _sqlx_migrations WHERE success ORDER BY version"
        )
        lab.check(
            not compatible("", data, ledger)
            and not compatible(wrong, data, ledger)
            and not compatible(key, data[:-1], ledger)
            and not compatible(key, data, b"invalid"),
            "recovery preflight failed open",
        )
        lab.check(compatible(key, data, ledger), "incompatible recovery set")
        postgres(["pg_restore", "--list"], data[:8], False)
        start = time.monotonic()
        sql("CREATE DATABASE recovered TEMPLATE template0;", "postgres")
        postgres(
            [
                "pg_restore",
                "--exit-on-error",
                "--single-transaction",
                "--no-owner",
                "--no-acl",
                "-U",
                "orbit",
                "-d",
                "recovered",
            ],
            data,
        )
        lab.check(
            sql("SELECT count(*) FROM executions WHERE status='succeeded'", "recovered")
            == b"1",
            "history missing",
        )
        sql(
            "ALTER DATABASE orbit RENAME TO fresh; ALTER DATABASE recovered RENAME TO orbit;",
            "postgres",
        )
        # Scale explicitly as Helm may preserve a live manual scale on a no-op.
        scale("api", 1)
        lab.check(sql("SELECT count(*) FROM executions") == b"1", "unexpected replay")
        base["worker"] = values["worker"]
        apply("upgrade", base)
        lab.verify(saved["agent"])
        lab.check(
            sql("SELECT count(*) FROM executions WHERE status='succeeded'") == b"2",
            "wrong final count",
        )
        lab.report(
            f"restored one result, one fresh task, recovery {time.monotonic() - start:.1f}s"
        )

    lab.cycle(snapshot)
    lab.cycle(fresh)


def witness():
    apply("install", fixed())
    agent, _ = lab.verify()
    before = {p["metadata"]["uid"] for p in lab.get("pods")}
    with separate_release():
        recovery()
    lab.check(
        before == {p["metadata"]["uid"] for p in lab.get("pods")}, "witness replaced"
    )
    proc, api = lab.forward("api", 8080)
    try:
        lab.check(
            lab.request(api + "/api/v1/agents/" + agent)["id"] == agent,
            "witness changed",
        )
    finally:
        proc.terminate()
        proc.wait(timeout=10)
    lab.report("independent release and marker preserved")


if __name__ == "__main__":
    lab.cycle(witness)
