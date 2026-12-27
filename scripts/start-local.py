#!/usr/bin/env python3
"""Bootstrap a private Compose development stack and start the demo run that waits for approval."""

import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import time
from http.client import HTTPConnection
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[1]
COMPOSE = ["docker", "compose", "--env-file", ".env", "-f", "deploy/compose/compose.yaml"]


def compose(*args, bootstrap=False):
    env = os.environ.copy()
    if bootstrap:
        # Compose interpolates the inactive worker even when only starting the API.
        env["ORBIT_WORKER_TOKEN"] = "unused"
    result = subprocess.run(COMPOSE + list(args), env=env, capture_output=True)
    if result.returncode:
        # Compose diagnostics can include interpolated secrets.
        raise SystemExit(f"Compose {args[0]} failed. Check Docker, .env, available ports "
                         "and disk space. Run the corresponding Compose step locally for details.")
    return result.stdout.decode().strip()


def wait(check, hint):
    for _ in range(90):
        try:
            result = check()
            if result:
                return result
        except OSError:
            pass
        time.sleep(1)
    raise SystemExit(hint)


def port(service, internal):
    host, number = compose("port", service, str(internal)).rsplit(":", 1)
    if host != "127.0.0.1":
        raise SystemExit("Local startup requires loopback-only ports.")
    return int(number)


def setting(lines, name):
    """The value Compose takes from .env: the last assignment, without quotes or a comment."""
    value = ""
    for line in lines:
        key, _, text = line.strip().removeprefix("export ").partition("=")
        if key.strip() == name:
            value = text.split(" #")[0].strip().strip("\"'")
    return value


def main():
    os.chdir(ROOT)
    os.umask(0o077)
    path = Path(".env")
    if path.is_symlink() or (path.exists() and not path.is_file()):
        raise SystemExit("Expected a regular file at .env. Move it aside and retry.")
    if not path.exists():
        with path.open("xb") as file:
            file.write(Path(".env.example").read_bytes())

    with open(".env", "a+") as settings:
        fcntl.flock(settings, fcntl.LOCK_EX | fcntl.LOCK_NB)
        settings.seek(0)
        configured = os.environ.get("ORBIT_WORKER_TOKEN") or setting(settings, "ORBIT_WORKER_TOKEN")
        config = json.loads(compose("config", "--format", "json", bootstrap=not configured))
        api = config["services"]["api"]["environment"]
        if api["ORBIT_AUTH_MODE"] != "dev" or api["ORBIT_ENV"] != "development":
            raise SystemExit("This quick start requires a local development configuration.")
        print("Building the local services and starting PostgreSQL, NATS and the API…", flush=True)
        compose("build", bootstrap=True)
        compose("up", "-d", "db", "nats", "api", bootstrap=True)
        # Interpolation for commands before the worker token exists.
        endpoint = compose("port", "api", "8080", bootstrap=True)
        if not endpoint.startswith("127.0.0.1:"):
            raise SystemExit("The API must be bound to IPv4 loopback.")

        def request(path, body=None, busy=None):
            conn = HTTPConnection(endpoint, timeout=10)
            try:
                conn.request("GET" if body is None else "POST", "/api/v1/" + path,
                             None if body is None else json.dumps(body),
                             {"Authorization": "Bearer " + api["ORBIT_DEV_TOKEN"],
                              "Content-Type": "application/json"})
                response = conn.getresponse()
                if busy and response.status == 429:
                    raise SystemExit(busy)
                if not 200 <= response.status < 300:
                    raise SystemExit(f"Local API returned HTTP {response.status} for {path}. "
                                     "Check development authentication and API logs.")
                return json.load(response)
            finally:
                conn.close()

        # Ask by name: the list is paged with the newest agents first.
        agents = wait(lambda: request("agents?q=" + quote("Demo: Notes Keeper")), "API unavailable. Check database and API logs.")
        agent = next((a for a in agents["items"] if a["name"] == "Demo: Notes Keeper"), None)
        if not agent:
            raise SystemExit("The demo agent \"Demo: Notes Keeper\" is missing. Enable demo seeding "
                             "on a fresh database or use the manual setup for a customized stack.")
        if not configured:
            token = request("worker-tokens", {"name": "local-mock", "harnesses": ["mock"]})["token"]
            os.fchmod(settings.fileno(), 0o600)
            settings.write("\nORBIT_WORKER_TOKEN=" + token + "\n")
            settings.flush()
            os.fsync(settings.fileno())
        compose("up", "-d")
        web = port("web", 3000)
        run = request("agents/" + agent["id"] + "/executions",
                      {"task": "Tidy the demo notes", "harness": "mock"},
                      busy="The demo agent is at its limit: earlier demo runs still wait for a decision, or it "
                           "started 60 runs this hour. Decide them at "
                           f"http://localhost:{web}/approvals and run this command again.")

        def waiting():
            status = request("executions/" + run["id"])["status"]
            if status in ("succeeded", "failed", "cancelled", "timed_out", "rejected"):
                raise SystemExit(f"The demo run ended as {status} before it asked for approval. "
                                 f"Inspect execution {run['id']} and worker logs.")
            pending = request("approvals?status=pending&executionId=" + run["id"])
            return bool(pending["items"])

        wait(waiting, "The demo run did not ask for approval. Check the worker and its token. "
                      "After resetting the database remove the stale ORBIT_WORKER_TOKEN line and rerun.")
        print("The demo agent read its notes and wants to add one. It waits for you.\n"
              f"Decide at http://localhost:{web}/approvals (the request stays open for 15 minutes).\n"
              f"The run: http://localhost:{web}/executions/{run['id']}")


if __name__ == "__main__":
    try:
        main()
    except BlockingIOError:
        sys.exit("Another local startup is in progress.")
    except (OSError, ValueError, KeyError):
        sys.exit("Local startup failed. Check Docker Compose, file permissions and API connectivity.")
