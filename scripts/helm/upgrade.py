"""Upgrade a known published chart while retaining its application version."""

import hashlib
import json
import os
import re
from pathlib import Path
import lifecycle as lab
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
        set(re.findall(r"^kind: (.+)$", rendered, re.M))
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


def exercise():
    values = fixed()
    del values["namespaceOnly"]
    change("install", previous, values)
    agent, issued = lab.verify()
    values["worker"] = {"enabled": True, "token": issued}
    change("upgrade", previous, values)
    lab.verify(agent)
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
    # Identical application images and migration history only.
    lab.run(lab.h + ["rollback", lab.ns, "2", "--wait"], timeout=340)
    lab.verify(agent)
    change("upgrade", lab.args.package, values)
    lab.verify(agent)
    lab.check(
        sql("SELECT count(*) FROM executions WHERE status='succeeded'") == "4",
        "repeated execution",
    )
    lab.report("chart rollback and re-upgrade verified")
    # Validate the SQL changes in a transaction without changing SQLx history.
    migrations = Path(__file__).resolve().parents[2] / "crates/orbit-store/migrations"
    scripts = [
        next(migrations.glob(f"{i:04d}_*.sql")).read_text() for i in range(117, 121)
    ]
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
    lab.report("117 through 120 applied transactionally and rolled back")


if __name__ == "__main__":
    lab.check(
        hashlib.sha256(previous.read_bytes()).hexdigest() == published,
        "wrong published package",
    )
    for package in (previous, lab.args.package):
        chart = lab.run(["helm", "show", "chart", str(package)])
        lab.check(
            re.search(r'^appVersion: "?0\.42\.0"?$', chart, re.M),
            "application version changed, rollback unsafe",
        )
    lab.report(
        "candidate SHA256 " + hashlib.sha256(lab.args.package.read_bytes()).hexdigest()
    )
    lab.cycle(exercise)
