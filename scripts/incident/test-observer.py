#!/usr/bin/env python3
"""Exercise the observer binary against a synthetic namespace, never a kubeconfig."""
import json
import os
import secrets
import ssl
import subprocess
import tempfile
import threading
import time
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[2]
DEPLOYMENTS = "/apis/apps/v1/namespaces/shop/deployments"
LISTS = {
    "/apis/apps/v1/namespaces/shop/replicasets": "ReplicaSetList",
    "/api/v1/namespaces/shop/pods": "PodList",
    "/api/v1/namespaces/shop/events": "EventList",
}


class Namespace(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send(self, status, value):
        body = json.dumps(value).encode() if value is not None else b""
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        url = urlsplit(self.path)
        args = parse_qs(url.query)
        calls = self.server.calls
        role = "observer" if url.path == DEPLOYMENTS else "investigator"
        if self.headers.get("Authorization") != "Bearer " + self.server.keys[role]:
            calls["wrong_identity"] += 1
            return self.send(403, {})
        obj = self.server.obj
        if url.path == DEPLOYMENTS and args.get("fieldSelector") == ["metadata.name=checkout"]:
            if args.get("watch") == ["true"]:
                calls["watch"] += 1
                if calls["watch"] == 1:
                    return self.send(410, {})
                time.sleep(2)
                return self.send(200, None)
            calls["sample"] += 1
            return self.send(200, dict(apiVersion="apps/v1", kind="DeploymentList",
                                       metadata=dict(resourceVersion="8"), items=[obj]))
        if url.path == DEPLOYMENTS + "/checkout":
            calls["diagnosis"] += 1
            return self.send(200, obj)
        if url.path in LISTS:
            calls[url.path] += 1
            return self.send(200, dict(kind=LISTS[url.path], metadata=dict(resourceVersion="8"), items=[]))
        calls["unexpected"] += 1
        self.send(403, {})

    def send_error(self, *args, **kwargs):
        self.server.calls["unexpected"] += 1
        super().send_error(*args, **kwargs)


def exercise(root, db, worker):
    fixture = ROOT / "crates/orbit-contracts/tests/fixtures/responsibility-v1/health-investigation.json"
    uid = json.loads(fixture.read_text())["subjects"][0]["resource"]["uid"]
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                    "-subj", "/CN=fixture", "-addext", "subjectAltName=IP:127.0.0.1",
                    "-addext", "basicConstraints=critical,CA:FALSE",
                    "-keyout", "key.pem", "-out", "ca.pem"], cwd=root, check=True, stderr=subprocess.DEVNULL)
    (root / "worker").symlink_to(worker)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(root / "ca.pem", root / "key.pem")
    with ThreadingHTTPServer(("127.0.0.1", 0), Namespace) as api:
        api.socket = tls.wrap_socket(api.socket, server_side=True)
        api.calls = Counter()
        api.keys = {role: secrets.token_hex(24) for role in ("observer", "investigator")}
        for role, value in api.keys.items():
            (root / role).write_text(value)
        api.obj = dict(apiVersion="apps/v1", kind="Deployment", spec=dict(replicas=2),
                       metadata=dict(name="checkout", namespace="shop", uid=uid, generation=1, resourceVersion="7"),
                       status=dict(observedGeneration=1, availableReplicas=0))
        threading.Thread(target=api.serve_forever, daemon=True).start()
        try:
            env = dict(os.environ, ORBIT_TEST_DATABASE_URL=db, ORBIT_OBSERVER_TEST_DIR=str(root),
                       ORBIT_OBSERVER_TEST_PORT=str(api.server_port))
            test = "responsibilities::observer_delivers_one_partial_report_without_manual_dispatch"
            result = subprocess.run(["cargo", "test", "--locked", "-p", "orbit-api", "--test",
                                     "api_integration", "--", "--ignored", "--exact", test], env=env)
        finally:
            api.shutdown()
            print(dict(api.calls), flush=True)
        result.check_returncode()
        if (api.calls["unexpected"] or api.calls["wrong_identity"] or api.calls["diagnosis"] != 1
                or api.calls["watch"] < 2 or not all(api.calls[path] for path in LISTS)):
            raise RuntimeError("unexpected read coverage, identity or request")


def main():
    os.chdir(ROOT)
    os.environ.pop("ORBIT_TEST_DATABASE_URL", None)
    os.environ.pop("DATABASE_URL", None)
    subprocess.run(["cargo", "build", "--locked", "-p", "orbit-worker", "--bin", "orbit-worker"], check=True)
    metadata = subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1"])
    worker = Path(json.loads(metadata)["target_directory"]) / "debug/orbit-worker"
    password = secrets.token_hex(24)
    image = os.environ.get("POSTGRES_TEST_IMAGE", "postgres:17-alpine")
    container = subprocess.check_output(["docker", "run", "-d", "-e", "POSTGRES_PASSWORD",
                                         "-p", "127.0.0.1::5432", image],
                                        env=dict(os.environ, POSTGRES_PASSWORD=password), text=True).strip()
    try:
        addr = subprocess.check_output(["docker", "port", container, "5432/tcp"], text=True).strip()
        for _ in range(60):
            if not subprocess.call(["docker", "exec", container, "pg_isready", "-h", "127.0.0.1",
                                    "-U", "postgres"], stdout=subprocess.DEVNULL):
                break
            time.sleep(1)
        else:
            raise TimeoutError("temporary database unavailable")
        with tempfile.TemporaryDirectory() as root:
            exercise(Path(root), f"postgres://postgres:{password}@{addr}/postgres", worker)
    finally:
        subprocess.run(["docker", "rm", "-fv", container], check=True, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    main()
