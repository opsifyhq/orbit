"""Exercise a reversible chart change or an explicitly forward-only application upgrade."""

import hashlib
import json
import os
import re
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

import delivery
import lifecycle as lab
import trust
from durable import seed
from fixed_release import fixed

previous = Path(os.environ["PREVIOUS_CHART"])
published = "74549a77abf6ea441650517ffa77d748914e8a475326290562e628fb94e45933"


def sql(query):
    return lab.run(
        lab.k
        + [
            "exec",
            "-i",
            "deploy/" + lab.ns + "-postgresql",
            "--",
            "psql",
            "-X",
            "-qAt",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            "orbit",
        ],
        query,
    )


def inventory():
    return sql("""SELECT (SELECT count(*) FROM users), (SELECT count(*) FROM agents),
      (SELECT count(*) FROM approvals), (SELECT count(*) FROM executions),
      (SELECT count(*) FROM artifacts), (SELECT count(*) FROM _sqlx_migrations WHERE success),
      (SELECT max(version) FROM _sqlx_migrations WHERE success);""")


def change(verb, package, values):
    data = json.dumps(values)
    rendered = lab.run(lab.h + ["template", lab.ns, str(package), "-f", "-"], data)
    lab.check(
        set(re.findall(r"^kind: (.+)$", rendered, re.MULTILINE))
        == {
            "Service",
            "ServiceAccount",
            "Deployment",
            "Secret",
            "PersistentVolumeClaim",
        },
        "unexpected release inventory",
    )
    cmd = lab.h + [verb, lab.ns, str(package), "--wait", "-f", "-"]
    if verb == "upgrade":
        cmd.append("--reset-values")
    lab.run(cmd, data, 340)


def running_images():
    images = {}
    for pod in lab.get("pods"):
        if pod["metadata"].get("deletionTimestamp"):
            continue
        component = pod["metadata"]["labels"]["app.kubernetes.io/component"]
        for container in pod["status"]["containerStatuses"]:
            lab.check(
                container.get("ready") and container.get("imageID"),
                "image evidence unavailable",
            )
            images[(component, container["name"])] = container["imageID"]
    lab.check(len(images) == 5, "unexpected container inventory")
    return images


def forward_upgrade(values, agent, before, claims, verify):
    # Withdraw the old worker while the old application is still in service.
    worker = values.pop("worker")
    del values["namespaceOnly"]
    change("upgrade", previous, values)
    for _ in range(80):
        if not any(
            p["metadata"]["labels"]["app.kubernetes.io/component"] == "worker"
            for p in lab.get("pods")
        ):
            break
        time.sleep(1)
    else:
        raise RuntimeError("worker still active")
    values["namespaceOnly"] = True
    # Hold the candidate before its process can start or apply SQL.
    started = time.monotonic()
    broken = values | {"api": {"tag": "absent-" + lab.ns}, "imagePullPolicy": "Never"}
    lab.preflight(broken)
    cmd = lab.h + [
        "upgrade",
        lab.ns,
        str(lab.args.package),
        "--reset-values",
        "--wait",
        "--timeout",
        "20s",
        "-f",
        "-",
    ]
    attempt = lab.sp.run(
        cmd, input=json.dumps(broken), text=True, capture_output=True, timeout=60
    )
    lab.check(
        attempt.returncode
        and any(
            c.get("state", {}).get("waiting", {}).get("reason") == "ErrImageNeverPull"
            and c["image"].endswith(":absent-" + lab.ns)
            for pod in lab.get("pods")
            for c in pod["status"].get("containerStatuses", [])
        ),
        "expected stalled candidate API",
    )
    lab.check(
        inventory() == before
        and not any(
            p["metadata"]["labels"]["app.kubernetes.io/component"] == "worker"
            for p in lab.get("pods")
        ),
        "unsafe work or migration during failed rollout",
    )
    values["api"] = {"replicas": 2}
    change("upgrade", lab.args.package, values)
    lab.report(
        f"recovered with two API replicas after {time.monotonic() - started:.1f}s"
    )

    current = inventory().split("|")
    prior = before.split("|")
    lab.check(current[:5] == prior[:5], "durable inventory changed")
    lab.check(
        int(current[5]) == int(prior[5]) + 5 and current[6] == "121",
        "unexpected migration ledger",
    )
    lab.check(
        claims == {p["metadata"]["uid"] for p in lab.get("pvc")}, "claims changed"
    )
    verify()
    ready = [
        pod
        for pod in lab.get("pods")
        if pod["metadata"]["labels"]["app.kubernetes.io/component"] == "api"
        and not pod["metadata"].get("deletionTimestamp")
        and all(
            c["ready"] and c["image"].endswith(":0.43.0")
            for c in pod["status"]["containerStatuses"]
        )
    ]
    lab.check(len(ready) == 2, "candidate replicas not ready")
    # Exercise version skew with intake closed. No task is submitted until
    # every old worker is gone and the new worker has checked in.
    for version in ("0.42.0", "0.43.0"):
        cutoff = sql("SELECT clock_timestamp()")
        values["worker"] = worker | {"tag": version}
        change("upgrade", lab.args.package, values)
        for _ in range(60):
            pods = [
                p
                for p in lab.get("pods")
                if p["metadata"]["labels"]["app.kubernetes.io/component"] == "worker"
            ]
            if (
                len(pods) == 1
                and not pods[0]["metadata"].get("deletionTimestamp")
                and pods[0]["spec"]["containers"][0]["image"].endswith(":" + version)
                and sql(
                    f"SELECT count(*) FROM worker_heartbeats WHERE version='{version}' AND last_heartbeat_at > '{cutoff}'::timestamptz"
                )
                == "1"
            ):
                break
            time.sleep(1)
        else:
            raise RuntimeError(
                "expected exclusive worker and fresh versioned heartbeat"
            )
        lab.check(inventory() == "|".join(current), "work changed during skew")
        verify()
        lab.report(f"worker {version} heartbeat with intake held")
    delivery.verify(sql, 1)
    lab.verify(agent, replay=True)
    delivery.verify(sql, 2)
    lab.check(
        sql("SELECT count(*) FROM executions WHERE status='succeeded'") == "2",
        "unexpected effect count",
    )
    lab.report(
        "forward-only migration through 121 and fresh output verified, no rollback"
    )


def exercise():
    values = fixed()
    del values["namespaceOnly"]
    if mode == "forward":
        roots, trust.material = trust.certificates(Path(directory), expired=False)
        trust.create("Secret", trust.bundle, stringData={"roots.pem": roots["old"]})
        values["caCertificates"] = {
            "enabled": True,
            "secretName": trust.bundle,
            "key": "roots.pem",
        }
    change("install", previous, values)
    agent, issued = lab.verify()
    if mode == "forward":
        delivery.register(agent)
    values["worker"] = {"enabled": True, "token": issued}
    change("upgrade", previous, values)
    lab.verify(agent)
    if mode == "forward":
        delivery.verify(sql, 1)
    previous_images = running_images()
    verify = seed(sql)
    before = inventory()
    claims = {obj["metadata"]["uid"] for obj in lab.get("pvc")}
    lab.report(
        "users, agents, approvals, executions, artifacts, migration count, last version: "
        + before
    )
    values["namespaceOnly"] = True
    invalid = values | {
        "launcher": {"enabled": True, "admissionPolicy": {"enabled": False}}
    }
    # Client only. Never submit the invalid profile.
    refusal = lab.sp.run(
        lab.h + ["template", lab.ns, str(lab.args.package), "-f", "-"],
        input=json.dumps(invalid),
        text=True,
        capture_output=True,
        timeout=30,
    )
    lab.check(
        refusal.returncode and "namespaceOnly" in refusal.stderr,
        "unsafe configuration accepted",
    )
    if mode == "forward":
        forward_upgrade(values, agent, before, claims, verify)
        verify()
        return
    for component in ("api", "web", "worker"):
        values.setdefault(component, {})["tag"] = "0.42.0"
    change("upgrade", lab.args.package, values)
    lab.check(inventory() == before, "inventory changed")
    lab.verify(agent)
    lab.check(
        claims == {obj["metadata"]["uid"] for obj in lab.get("pvc")},
        "claim replacement",
    )
    lab.check(
        sql("SELECT count(*) FROM executions WHERE status='succeeded'") == "2",
        "effect count",
    )
    lab.report("upgrade preserved inventory, claims and credential usability")
    lab.check(running_images() == previous_images, "image change, refusing rollback")
    # Identical application images and migration history only.
    lab.run(lab.h + ["rollback", lab.ns, "2", "--wait"], timeout=340)
    lab.verify(agent)
    change("upgrade", lab.args.package, values)
    lab.verify(agent)
    lab.check(
        sql("SELECT count(*) FROM executions WHERE status='succeeded'") == "4",
        "repeated execution",
    )
    verify()
    lab.report("chart rollback and re-upgrade verified")
    # Validate the SQL changes in a transaction without changing SQLx history.
    migrations = Path(__file__).resolve().parents[2] / "crates/orbit-store/migrations"
    candidates = sorted(
        (int(path.name.split("_", 1)[0]), path)
        for path in migrations.glob("[0-9][0-9][0-9][0-9]_*.sql")
        if int(path.name.split("_", 1)[0]) > 116
    )
    lab.check(
        candidates and candidates[0][0] == 117 and candidates[-1][0] >= 121,
        "incomplete SQL probe",
    )
    scripts = [path.read_text() for _, path in candidates]
    lab.check(
        sql("SELECT max(version) FROM _sqlx_migrations WHERE success") == "116",
        "unexpected predecessor schema",
    )
    try:
        sql("BEGIN;\n" + "\n".join(scripts[:3]) + "\nSELECT 1 / 0;")
    except RuntimeError:
        lab.check(
            sql("SELECT to_regclass('intake_sources') IS NULL") == "t",
            "failed migration leaked state",
        )
    else:
        raise RuntimeError("expected SQL transaction failure")
    lab.report("failed SQL transaction left no intake table")
    sql("BEGIN;\n" + "\n".join(scripts) + "\nROLLBACK;")
    lab.check(
        sql("SELECT to_regclass('intake_sources') IS NULL") == "t",
        "SQL probe left changes",
    )
    lab.report(
        f"117 through {candidates[-1][0]} applied transactionally and rolled back"
    )


if __name__ == "__main__":
    lab.check(
        hashlib.sha256(previous.read_bytes()).hexdigest() == published,
        "wrong published package",
    )

    lab.check(
        not os.environ.get("ORBIT_HELM_TEST_TAG")
        and not os.environ.get("ORBIT_HELM_TEST_REGISTRY"),
        "use published application versions",
    )
    mode = os.environ.get("UPGRADE_MODE", "chart")
    lab.check(mode in ("chart", "forward"), "choose chart or forward")
    target = lab.run(["helm", "show", "chart", str(lab.args.package)])
    version = re.search(r'^appVersion: "?([0-9.]+)"?$', target, re.MULTILINE)
    lab.check(version and version[1] in ("0.42.0", "0.43.0"), "unsupported candidate")
    if mode == "forward":
        lab.check(version[1] == "0.43.0", "forward requires 0.43.0")
        lab.check(
            hashlib.sha256(lab.args.package.read_bytes()).hexdigest()
            == "cf55a2718274f97c1a2b05e4a53921109bde335907bd1b9a29b095f95957978d",
            "expected published 0.43.0",
        )
        lab.report("forward mode, application rollback disabled")
    else:
        lab.report("chart-only mode, explicitly pinning 0.42.0 application images")
    lab.report(
        "candidate SHA256 " + hashlib.sha256(lab.args.package.read_bytes()).hexdigest()
    )
    with ExitStack() as stack:
        trust.cleanup = stack
        directory = stack.enter_context(tempfile.TemporaryDirectory())
        lab.cycle(exercise)
