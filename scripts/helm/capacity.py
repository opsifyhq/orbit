"""Small fixed worker load point. Requires a disposable release and cgroup v2."""

import concurrent.futures
import json
import secrets
import time
from urllib.error import HTTPError

import lifecycle as lab
from fixed_release import apply, fixed


def counters():
    values = lab.run(
        lab.k
        + [
            "exec",
            "deploy/" + lab.ns + "-worker",
            "--",
            "sh",
            "-ec",
            "cd /sys/fs/cgroup; cat memory.current memory.peak; grep -E '^(usage_usec|throttled_usec) ' cpu.stat",
        ]
    )
    current, peak, *cpu = values.splitlines()
    return int(current), int(peak), dict(line.split() for line in cpu)


def db(sql):
    return lab.run(
        lab.k
        + [
            "exec",
            "deploy/" + lab.ns + "-postgresql",
            "--",
            "psql",
            "-U",
            "orbit",
            "-Atc",
            sql,
        ]
    )


def exercise():
    values = fixed()
    start = time.monotonic()
    apply("install", values)
    agent, issued = lab.verify()
    values["worker"] = {
        "enabled": True,
        "token": issued,
        "concurrency": 1,
        "resources": {
            "requests": {"ephemeral-storage": "64Mi"},
            "limits": {"ephemeral-storage": "2Gi"},
        },
    }
    apply("upgrade", values)
    lab.report(f"ready after {time.monotonic() - start:.1f}s")
    # Exercise invalid requests without changing namespace quota or the release.
    pod = next(
        p
        for p in lab.get("pods")
        if p["metadata"]["labels"]["app.kubernetes.io/component"] == "worker"
    )
    resources = pod["spec"]["containers"][0]["resources"]
    lab.check(
        resources["requests"]["ephemeral-storage"] == "64Mi", "missing storage request"
    )
    probe = {
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {"name": lab.ns + "-dry"},
        "spec": {
            "automountServiceAccountToken": False,
            "securityContext": pod["spec"]["securityContext"],
            "containers": [
                {
                    "name": "check",
                    "image": pod["spec"]["containers"][0]["image"],
                    "securityContext": pod["spec"]["containers"][0]["securityContext"],
                    "resources": {"requests": {"cpu": "2"}, "limits": {"cpu": "1"}},
                }
            ],
        },
    }
    result = lab.sp.run(
        lab.k + ["create", "--dry-run=server", "-f", "-"],
        input=json.dumps(probe),
        capture_output=True,
        text=True,
        timeout=30,
    )
    lab.check(
        result.returncode != 0 and "less than or equal to cpu limit" in result.stderr,
        "resource refusal not observed",
    )
    lab.report("oversized CPU request refused")
    time.sleep(2)
    idle, _, before = counters()
    lab.verify(agent, concurrency=1)
    proc, api = lab.forward("api", 8080)
    root = api + "/api/v1"

    def submit(task):
        for attempt in range(10):
            try:
                row = lab.request(
                    root + "/agents/" + agent + "/executions",
                    {"task": task, "harness": "mock"},
                )
                return row["id"], attempt
            except HTTPError as error:
                if error.code != 429:
                    raise
                error.close()
                time.sleep(min(2, 0.25 * 2**attempt))
        raise RuntimeError("agent admission did not recover")

    try:
        for size in (1, 4, 4):
            tasks = [secrets.token_hex(16) for _ in range(size)]
            start = time.monotonic()
            with concurrent.futures.ThreadPoolExecutor(max_workers=size) as pool:
                ids, retries = zip(*pool.map(submit, tasks))
            lab.check(len(set(ids)) == size, "duplicate identifier")
            backlog = 0
            for _ in range(120):
                rows = [lab.request(root + "/executions/" + i) for i in ids]
                backlog = max(backlog, sum(r["status"] == "queued" for r in rows))
                if all(r["status"] == "succeeded" for r in rows):
                    break
                time.sleep(0.5)
            lab.check(
                all(
                    r["status"] == "succeeded" and r["output"]["task"] == task
                    for r, task in zip(rows, tasks)
                ),
                "unexpected terminal result",
            )
            lab.report(
                f"count={size} drain={time.monotonic() - start:.2f}s sampled_queue={backlog} refusals={sum(retries)}"
            )
    finally:
        proc.terminate()
        proc.wait(timeout=10)
    lab.check(
        db("SELECT count(*) FROM executions WHERE status='succeeded'") == "10",
        "unexpected execution count",
    )
    lab.run(
        lab.k
        + [
            "exec",
            "deploy/" + lab.ns + "-worker",
            "--",
            "sh",
            "-ec",
            "dd if=/dev/zero bs=1M count=64 2>/dev/null | sha256sum | grep -q '^3b6a07d0'",
        ]
    )
    _, peak, after = counters()
    restarts = sum(
        c["restartCount"]
        for p in lab.get("pods")
        for c in p["status"]["containerStatuses"]
    )
    lab.report(f"idle_bytes={idle} peak_bytes={peak} restarts={restarts}")
    for field in ("usage_usec", "throttled_usec"):
        lab.report(f"{field}={int(after[field]) - int(before[field])}")
    lab.check(restarts == 0, "unexpected restart")


if __name__ == "__main__":
    lab.cycle(exercise)
