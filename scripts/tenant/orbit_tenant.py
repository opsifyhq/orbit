#!/usr/bin/env python3
"""Run ORBIT from one exact commit as a hosted tenant of a shared Kubernetes cluster.

The platform hands out a public TenantContract (v2) and short-lived access that may manage
one Deployment behind one Service. The Helm chart needs far more than that, so this script
runs web, API and launcher as one pod. See README.md in this folder.
"""

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
COMPONENTS = ("api", "web", "launcher", "worker")
PLATFORM = "linux/arm64"
MANIFEST_TYPE = "application/vnd.oci.image.manifest.v1+json"
MAX_BLOB = 1 << 30
# Only for `psql` in the init container. No ORBIT image has a PostgreSQL client.
PSQL_IMAGE = (
    "postgres:17.5-bookworm"
    "@sha256:fbcea1bd13b6a882cd6caa6b58db3ae5c102efe50ec625b3e2a5cbc50db5bfe4"
)
MANAGER = "orbit-tenant-script"
WORKER_SELECTOR = "app.kubernetes.io/name=orbit-worker"
DIGEST = re.compile(r"sha256:[0-9a-f]{64}")
TOKEN_DIR = "/run/orbit"
SERVICE_ACCOUNT_DIR = "/var/run/secrets/kubernetes.io/serviceaccount"

PREPARE = """set -eu
umask 077
head -c 32 /dev/urandom | od -An -vtx1 | tr -d ' \\n' > /run/orbit/launcher-token
test "$(wc -c < /run/orbit/launcher-token)" -eq 64
psql -XAtqw -v ON_ERROR_STOP=1 -v schema="$ORBIT_SCHEMA" <<'SQL'
CREATE SCHEMA IF NOT EXISTS :"schema";
SQL
"""
# The control namespace takes no extra Secret, so the key that encrypts stored credentials
# is the random 32-character cookie value of the sign-in binding. ORBIT has no other use for it.
API = """set -eu
if [ "${#KEY_SOURCE}" -ne 32 ]; then
  echo "the cookie value of the sign-in binding must be 32 characters" >&2; exit 1
fi
ORBIT_MASTER_KEY=$(printf %s "$KEY_SOURCE" | base64 -w0)
ORBIT_LAUNCHER_TOKEN=$(cat /run/orbit/launcher-token)
unset KEY_SOURCE
export ORBIT_MASTER_KEY ORBIT_LAUNCHER_TOKEN
exec /usr/local/bin/orbit-api
"""
LAUNCHER = """set -eu
ORBIT_LAUNCHER_TOKEN=$(cat /run/orbit/launcher-token)
export ORBIT_LAUNCHER_TOKEN
exec /usr/local/bin/orbit-launcher
"""


class Refused(Exception):
    """A rule of this script does not hold, or a tool failed. The text is for the user."""


def need(condition, message):
    if not condition:
        raise Refused(message)


def run(args, **options):
    try:
        return subprocess.run(args, check=False, **options)
    except FileNotFoundError:
        raise Refused(f"{args[0]} is not installed or not on PATH") from None
    except subprocess.TimeoutExpired:
        raise Refused(f"{args[0]} did not answer in time") from None


def inside_checkout(path):
    path = Path(path).resolve()
    return any((folder / ".git").exists() for folder in (path, *path.parents))


def read_json(path, what):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError) as error:
        raise Refused(f"cannot read {what}: {type(error).__name__}") from None


# ---------------------------------------------------------------------------- build


def git(*args):
    result = run(["git", "-C", str(ROOT), *args], capture_output=True, text=True)
    return result.stdout if result.returncode == 0 else None


def check_revision(revision):
    need(re.fullmatch("[0-9a-f]{40}", revision or ""), "give the full 40-character commit")
    need((git("cat-file", "-t", revision) or "").strip() == "commit",
         f"commit {revision} is not in this repository; fetch it first")
    dockerfile = git("show", f"{revision}:deploy/docker/launcher.Dockerfile") or ""
    need("TARGETARCH" in dockerfile,
         "this commit builds an amd64-only launcher; choose one with the arm64 launcher image")


def archive_digest(path):
    """The manifest digest of an OCI archive that the platform's stager accepts."""
    try:
        with tarfile.open(path) as archive:
            members = {}
            for member in archive:
                if member.isdir():
                    continue
                need(member.isreg() and 0 < member.size <= MAX_BLOB and member.name not in members,
                     f"{Path(path).name}: unexpected or oversized entry in the archive")
                members[member.name] = member

            def blob(descriptor):
                need(DIGEST.fullmatch(descriptor["digest"]), "invalid digest in the archive")
                raw = archive.extractfile(
                    members["blobs/sha256/" + descriptor["digest"][7:]]).read()
                need("sha256:" + hashlib.sha256(raw).hexdigest() == descriptor["digest"],
                     f"{Path(path).name}: content does not match its digest")
                return json.loads(raw)

            found = json.loads(archive.extractfile(members["index.json"]).read())["manifests"]
            need(len(found) == 1, f"{Path(path).name}: expected one image, found {len(found)}")
            manifest = blob(found[0])
            need(manifest.get("mediaType") == MANIFEST_TYPE, f"{Path(path).name}: not an OCI image")
            config = blob(manifest["config"])
            for layer in manifest["layers"]:
                need("blobs/sha256/" + layer["digest"][7:] in members, "a layer is missing")
    except (OSError, KeyError, TypeError, ValueError, tarfile.TarError) as error:
        raise Refused(f"{Path(path).name}: not a readable OCI archive "
                      f"({type(error).__name__})") from None
    need(f"{config.get('os')}/{config.get('architecture')}" == PLATFORM,
         f"{Path(path).name}: not a {PLATFORM} image")
    return found[0]["digest"]


def build(revision, out=None, docker_context=None, components=COMPONENTS):
    check_revision(revision)
    if out is None:
        out = Path(tempfile.mkdtemp(prefix="orbit-tenant-"))
    else:
        out = Path(out).resolve()
        need(not inside_checkout(out), "keep the images outside any Git checkout")
        need(not out.exists() or (out.is_dir() and not any(out.iterdir())),
             "the output folder must be new or empty")
        out.mkdir(mode=0o700, parents=True, exist_ok=True)
        out.chmod(0o700)
    docker = ["docker", *(["--context", docker_context] if docker_context else [])]
    images = {}
    with tempfile.TemporaryDirectory(prefix="orbit-source-") as source:
        packed = Path(source) / "source.tar"
        tree = Path(source) / "tree"
        tree.mkdir()
        need(git("archive", "--format=tar", "-o", str(packed), revision) is not None,
             "git archive failed")
        need(run(["tar", "-xf", str(packed), "-C", str(tree)]).returncode == 0,
             "could not unpack the commit")
        packed.unlink()
        for component in components:
            print(f"==> {component}: building {revision[:12]} for {PLATFORM}", flush=True)
            target = out / f"{component}.tar"
            result = run([
                *docker, "buildx", "build", "--platform", PLATFORM,
                "--provenance=false", "--sbom=false",
                "--label", f"org.opencontainers.image.revision={revision}",
                "-f", str(tree / "deploy/docker" / f"{component}.Dockerfile"),
                "--output", f"type=oci,dest={target}", str(tree),
            ])
            need(result.returncode == 0, f"building {component} failed")
            images[component] = {"archive": target.name, "digest": archive_digest(target)}
    record = out / "images.json"
    record.write_text(json.dumps(
        {"revision": revision, "platform": PLATFORM, "images": images}, indent=2) + "\n")
    print(f"\nImages of {revision} in {out}:")
    for component, image in images.items():
        print(f"  {component:9} {image['digest']}")
    print(f"\nHave the platform operator stage each archive, then use --images {record}")
    return record


# ------------------------------------------------------------------------- manifest


def load_images(path):
    images = read_json(path, "the image list")
    need(re.fullmatch("[0-9a-f]{40}", str(images.get("revision", ""))), "image list has no commit")
    need(images.get("platform") == PLATFORM, f"the images are not for {PLATFORM}")
    found = images.get("images") or {}
    need(set(found) == set(COMPONENTS),
         "the image list must name " + ", ".join(COMPONENTS))
    need(all(DIGEST.fullmatch(str(image.get("digest"))) for image in found.values()),
         "every image needs a sha256 digest")
    return images["revision"], {name: image["digest"] for name, image in found.items()}


def load_contract(path):
    doc = read_json(path, "the contract")
    need(doc.get("kind") == "TenantContract" and str(doc.get("apiVersion", "")).endswith("/v2"),
         "this needs a hosted TenantContract v2")
    try:
        ready = doc["readiness"]
        missing = [name for name in ("publicCA", "domainRegistered", "installer",
                                     "runtimeSecretGrant", "service", "provisioner")
                   if ready.get(name) is not True]
        missing += [f"binding {name}" for name in ("oidc", "database")
                    if ready["bindings"].get(name) is not True]
        need(not missing, "the platform has not finished this tenant: " + ", ".join(missing))
        need(doc["registry"]["platform"] == PLATFORM, f"the registry does not take {PLATFORM}")
        need(doc["database"]["mode"] == "verify-full"
             and doc["database"]["migration"] == "application",
             "ORBIT needs a database with verified TLS that it may migrate itself")
        need(doc["installation"]["deployment"] == "control", "unexpected Deployment name")
        need(doc["namespaces"]["control"] != doc["namespaces"]["workload"],
             "control and workload must be separate namespaces")
        need(doc["identity"]["redirectURI"] == f"https://{doc['ingress']['host']}/auth/callback",
             "the tenant must register ORBIT's callback path, /auth/callback")
        for path_ in (("context",), ("trust", "configMap"), ("trust", "bundle"),
                      ("database", "caKey"), ("bindings", "secrets", "oidc"),
                      ("bindings", "secrets", "database"), ("registry", "repository"),
                      ("registry", "pullSecret"), ("identity", "issuer"),
                      ("identity", "clientId"), ("ingress", "backend", "selector"),
                      ("ingress", "backend", "service"), ("ingress", "backend", "port"),
                      ("identities", "installer", "serviceAccount"),
                      ("identities", "provisioner", "serviceAccount")):
            value = doc
            for key in path_:
                value = value[key]
            need(value, f"the contract has no {'.'.join(path_)}")
    except (KeyError, TypeError, AttributeError) as error:
        raise Refused(f"the contract is incomplete: {error}") from None
    return doc


def check_session(session):
    need(re.fullmatch("[a-z][a-z0-9]{0,19}", session or ""),
         "a session name is 1 to 20 lowercase letters and digits, starting with a letter")


UNITS = {"": 1, "m": 0.001, "k": 1e3, "M": 1e6, "G": 1e9, "Ki": 2**10, "Mi": 2**20, "Gi": 2**30}


def quantity(text):
    match = re.fullmatch(r"([0-9.]+)([A-Za-z]*)", str(text))
    need(match and match[2] in UNITS, f"cannot read the quantity {text!r}")
    return float(match[1]) * UNITS[match[2]]


def check_quota(pod, quota):
    """The pod must fit the namespace quota, or Kubernetes creates no pod at all."""
    for kind in ("requests", "limits"):
        for resource in ("cpu", "memory"):
            allowed = (quota or {}).get(f"{kind}.{resource}")
            if allowed is None:
                continue
            of = lambda c: quantity(c["resources"][kind][resource])  # noqa: E731
            used = max(sum(map(of, pod["containers"])), *map(of, pod["initContainers"]))
            need(used <= quantity(allowed),
                 f"the pod's {kind}.{resource} does not fit the tenant quota of {allowed}")


def manifest(doc, revision, digests, session, access_group, jwks_url=None, psql_image=PSQL_IMAGE):
    check_session(session)
    need(access_group and access_group.strip() == access_group and access_group.isprintable(),
         "give the group that the sign-in service puts in the token")
    need(re.fullmatch(r"\S+@sha256:[0-9a-f]{64}", psql_image), "pin the psql image by digest")
    control = doc["namespaces"]["control"]
    backend = doc["ingress"]["backend"]
    repository = doc["registry"]["repository"]
    public = "https://" + doc["ingress"]["host"]
    issuer = doc["identity"]["issuer"]
    oidc = doc["bindings"]["secrets"]["oidc"]
    database = doc["bindings"]["secrets"]["database"]
    schema = "orbit_" + session
    images = {name: f"{repository}@{digest}" for name, digest in digests.items()}

    def plain(values):
        return [{"name": name, "value": value} for name, value in values.items()]

    def secret(name, keys):
        return [{"name": variable, "valueFrom": {"secretKeyRef": {"name": name, "key": key}}}
                for variable, key in keys.items()]

    def resources(cpu, memory, max_cpu, max_memory):
        return {"requests": {"cpu": cpu, "memory": memory},
                "limits": {"cpu": max_cpu, "memory": max_memory}}

    def curl(port, path):
        return {"exec": {"command": ["curl", "-fsS", "-o", "/dev/null", "--max-time", "3",
                                     f"http://127.0.0.1:{port}{path}"]}}

    def probes(ready, alive):
        return {"startupProbe": {**alive, "periodSeconds": 3, "timeoutSeconds": 5,
                                 "failureThreshold": 60},
                "readinessProbe": {**ready, "periodSeconds": 10, "timeoutSeconds": 5},
                "livenessProbe": {**alive, "periodSeconds": 20, "timeoutSeconds": 5}}

    security = {"runAsNonRoot": True, "allowPrivilegeEscalation": False,
                "readOnlyRootFilesystem": True, "capabilities": {"drop": ["ALL"]}}
    trust = {"name": "ca", "mountPath": "/ca", "readOnly": True}
    token = {"name": "launcher-token", "mountPath": TOKEN_DIR}
    root = {"httpGet": {"path": "/", "port": backend["port"]}}

    prepare = {
        "name": "prepare", "image": psql_image, "imagePullPolicy": "IfNotPresent",
        "command": ["/bin/sh", "-c", PREPARE], "securityContext": security,
        "env": plain({"ORBIT_SCHEMA": schema, "PGSSLMODE": "verify-full",
                      "PGSSLROOTCERT": "/ca/" + doc["database"]["caKey"],
                      "PGCONNECT_TIMEOUT": "10"})
        + secret(database, {"PGHOST": "host", "PGPORT": "port", "PGDATABASE": "database",
                            "PGUSER": "username", "PGPASSWORD": "password"}),
        "volumeMounts": [trust, token], "resources": resources("50m", "64Mi", "500m", "256Mi"),
    }
    web = {
        "name": "web", "image": images["web"], "imagePullPolicy": "IfNotPresent",
        # The image names its user; Kubernetes can only check a number for runAsNonRoot.
        "securityContext": {**security, "runAsUser": 1000, "runAsGroup": 1000},
        "ports": [{"name": "http", "containerPort": backend["port"]}],
        "env": plain({"NODE_ENV": "production", "NEXT_TELEMETRY_DISABLED": "1",
                      "HOSTNAME": "0.0.0.0", "PORT": str(backend["port"]),
                      "ORBIT_API_INTERNAL_URL": "http://127.0.0.1:8081"}),
        "volumeMounts": [{"name": "web-cache", "mountPath": "/app/apps/web/.next/cache"},
                         {"name": "web-tmp", "mountPath": "/tmp"}],
        "resources": resources("50m", "128Mi", "500m", "512Mi"), **probes(root, root),
    }
    api = {
        "name": "api", "image": images["api"], "imagePullPolicy": "IfNotPresent",
        "command": ["/bin/sh", "-c", API], "securityContext": security,
        "env": plain({
            "ORBIT_ENV": "development",
            "ORBIT_HTTP_ADDR": "127.0.0.1:8081",
            "ORBIT_PUBLIC_BASE_URL": public,
            "ORBIT_CORS_ORIGINS": public,
            # Every request arrives through web in this pod.
            "ORBIT_TRUSTED_PROXIES": "127.0.0.1/32",
            "ORBIT_EVENTS_DRIVER": "memory",
            # The tenant's login allows five connections; one stays free for `prepare`.
            "ORBIT_DB_MAX_CONNECTIONS": "4",
            "ORBIT_DATABASE_SSLMODE": "verify-full",
            "PGSSLROOTCERT": "/ca/" + doc["database"]["caKey"],
            "PGOPTIONS": f"-c search_path={schema}",
            "ORBIT_AUTH_MODE": "oidc",
            "ORBIT_OIDC_ISSUER": issuer,
            "ORBIT_OIDC_AUDIENCE": doc["identity"]["clientId"],
            "ORBIT_OIDC_CLIENT_ID": doc["identity"]["clientId"],
            "ORBIT_OIDC_REDIRECT_URI": doc["identity"]["redirectURI"],
            "ORBIT_OIDC_JWKS_URL": jwks_url or issuer.rstrip("/") + "/keys",
            "ORBIT_OIDC_SCOPES": "openid profile email groups",
            "ORBIT_OIDC_ROLE_CLAIM": "groups",
            "ORBIT_OIDC_GROUP_ROLES": json.dumps({access_group: "owner"}),
            "ORBIT_OIDC_REQUIRE_MAPPED_GROUP": "true",
            "ORBIT_OIDC_SYNC_ROLES": "false",
            "SSL_CERT_FILE": "/ca/" + doc["trust"]["bundle"],
            "ORBIT_LAUNCHER_URL": "http://127.0.0.1:8090",
            "ORBIT_LAUNCHER_TARGET": "kubernetes",
            "ORBIT_WORKER_API_URL":
                f"http://{backend['service']}.{control}.svc.cluster.local:{backend['port']}",
            # A profile must name the tenant's own image; nothing falls back to a public one.
            "ORBIT_IMAGE_PREFIX": repository,
            "ORBIT_IMAGE_TAG": f"{revision}@{digests['worker']}",
            "ORBIT_SEED_DEMO": "true",
            "ORBIT_SEED_WORKER_PROFILE": "false",
        }) + secret(database, {"ORBIT_DATABASE_HOST": "host", "ORBIT_DATABASE_PORT": "port",
                               "ORBIT_DATABASE_NAME": "database",
                               "ORBIT_DATABASE_USER": "username",
                               "ORBIT_DATABASE_PASSWORD": "password"})
        + secret(oidc, {"ORBIT_OIDC_CLIENT_SECRET": "client_secret", "KEY_SOURCE": "cookie"}),
        "volumeMounts": [trust, {**token, "readOnly": True},
                         {"name": "api-tmp", "mountPath": "/tmp"}],
        "resources": resources("100m", "256Mi", "2", "1Gi"),
        **probes(curl(8081, "/readyz"), curl(8081, "/healthz")),
    }
    launcher = {
        "name": "launcher", "image": images["launcher"], "imagePullPolicy": "IfNotPresent",
        "command": ["/bin/sh", "-c", LAUNCHER], "securityContext": security,
        "env": plain({"HOME": "/tmp", "ORBIT_LAUNCHER_ADDR": "127.0.0.1:8090",
                      "ORBIT_LAUNCHER_NAMESPACE": doc["namespaces"]["workload"],
                      "ORBIT_LAUNCHER_IMAGE_PULL_SECRET": doc["registry"]["pullSecret"]}),
        "volumeMounts": [{**token, "readOnly": True},
                         {"name": "launcher-tmp", "mountPath": "/tmp"},
                         {"name": "provisioner", "mountPath": SERVICE_ACCOUNT_DIR,
                          "readOnly": True}],
        "resources": resources("20m", "64Mi", "500m", "256Mi"),
        **probes(curl(8090, "/healthz"), curl(8090, "/healthz")),
    }
    pod = {
        "serviceAccountName": doc["identities"]["provisioner"]["serviceAccount"],
        "automountServiceAccountToken": False,
        "enableServiceLinks": False,
        "terminationGracePeriodSeconds": 30,
        "securityContext": {"runAsNonRoot": True, "runAsUser": 10001, "runAsGroup": 10001,
                            "fsGroup": 10001, "seccompProfile": {"type": "RuntimeDefault"}},
        "imagePullSecrets": [{"name": doc["registry"]["pullSecret"]}],
        "initContainers": [prepare],
        "containers": [web, api, launcher],
        "volumes": [
            {"name": "ca", "configMap": {"name": doc["trust"]["configMap"]}},
            {"name": "launcher-token", "emptyDir": {"medium": "Memory", "sizeLimit": "1Mi"}},
            {"name": "web-cache", "emptyDir": {"sizeLimit": "256Mi"}},
            {"name": "web-tmp", "emptyDir": {"sizeLimit": "64Mi"}},
            {"name": "api-tmp", "emptyDir": {"sizeLimit": "64Mi"}},
            {"name": "launcher-tmp", "emptyDir": {"sizeLimit": "64Mi"}},
            {"name": "provisioner", "projected": {"sources": [
                {"serviceAccountToken": {"path": "token", "expirationSeconds": 3600}},
                {"configMap": {"name": "kube-root-ca.crt",
                               "items": [{"key": "ca.crt", "path": "ca.crt"}]}}]}},
        ],
    }
    check_quota(pod, doc.get("quota"))
    selector = dict(backend["selector"])
    marks = {"app.kubernetes.io/managed-by": MANAGER, "orbit.session": session,
             "orbit.revision": revision}
    return {
        "apiVersion": "apps/v1", "kind": "Deployment",
        "metadata": {"name": doc["installation"]["deployment"], "namespace": control,
                     "labels": {**selector, **marks}},
        "spec": {
            # The event bus is in memory and the database login is small: never two at once.
            "replicas": 1, "strategy": {"type": "Recreate"}, "revisionHistoryLimit": 1,
            "selector": {"matchLabels": selector},
            "template": {"metadata": {"labels": {**selector, **marks}}, "spec": pod},
        },
    }


# -------------------------------------------------------------------------- cluster


class Cluster:
    """kubectl with one explicit access file and context, never the user's default."""

    def __init__(self, doc, config):
        need(Path(config).is_file(), "the access file does not exist")
        self.doc, self.config = doc, str(Path(config).resolve())

    def kubectl(self, namespace, *args, data=None):
        environment = {k: v for k, v in os.environ.items() if k != "KUBECONFIG"}
        result = run(["kubectl", "--kubeconfig", self.config, "--context", self.doc["context"],
                      "--request-timeout", "20s", "-n", namespace, *args],
                     input=data, text=True, capture_output=True, timeout=60, env=environment)
        if result.returncode:
            raise Refused(f"kubectl {args[0]} failed: {result.stderr.strip()[-500:]}")
        for line in result.stderr.splitlines():
            if line.startswith("Warning:"):
                print(line, file=sys.stderr)
        return result.stdout

    def items(self, namespace, *args):
        return json.loads(self.kubectl(namespace, "get", *args, "-o", "json"))["items"]

    def control(self):
        raw = self.kubectl(self.doc["namespaces"]["control"], "get", "deployment",
                           self.doc["installation"]["deployment"], "--ignore-not-found",
                           "-o", "json")
        return json.loads(raw) if raw.strip() else None


def installer(doc, config):
    """The tenant's own restricted access. Anything broader is refused."""
    path = Path(config)
    need(path.is_file(), "the access file does not exist")
    need(not path.stat().st_mode & 0o077, "the access file must be readable only by you")
    need(not inside_checkout(path), "keep the access file outside any Git checkout")
    cluster = Cluster(doc, config)
    account = doc["identities"]["installer"]
    expected = (f"system:serviceaccount:{account.get('namespace', doc['namespaces']['control'])}"
                f":{account['serviceAccount']}")
    actual = cluster.kubectl(doc["namespaces"]["control"], "auth", "whoami", "-o",
                             "jsonpath={.status.userInfo.username}").strip()
    need(actual == expected, "this is not the tenant's installer access; have it issued again")
    return cluster


def check_owner(deployment, session):
    labels = deployment["metadata"].get("labels") or {}
    need(labels.get("app.kubernetes.io/managed-by") == MANAGER,
         "the control Deployment was not created by this script; leaving it alone")
    found = labels.get("orbit.session")
    need(found == session, f"session {found!r} is running here, not {session!r}; leaving it alone")
    return labels


def condition(deployment):
    return "; ".join(f"{c['type']}: {c.get('reason')}"
                     for c in (deployment.get("status") or {}).get("conditions", [])
                     if c.get("status") != "True" or c["type"] == "ReplicaFailure")


def is_ready(deployment):
    status = deployment.get("status") or {}
    return (status.get("observedGeneration", 0) >= deployment["metadata"].get("generation", 1)
            and status.get("updatedReplicas") == status.get("replicas") == 1
            and status.get("availableReplicas") == 1)


def deploy(doc, config, revision, digests, session, access_group, timeout=300, pause=5, **options):
    wanted = manifest(doc, revision, digests, session, access_group, **options)
    cluster = installer(doc, config)
    control = doc["namespaces"]["control"]
    service = json.loads(cluster.kubectl(control, "get", "service",
                                         doc["ingress"]["backend"]["service"], "-o", "json"))
    need(service["spec"].get("selector") == doc["ingress"]["backend"]["selector"],
         "the platform's Service does not match the contract")
    current = cluster.control()
    if current is None:
        cluster.kubectl(control, "create", "-f", "-", data=json.dumps(wanted))
    else:
        check_owner(current, session)
        need(not current["metadata"].get("deletionTimestamp"), "the session is being removed")
        # Refuses to overwrite a change made since the read above.
        wanted["metadata"].update(uid=current["metadata"]["uid"],
                                  resourceVersion=current["metadata"]["resourceVersion"])
        cluster.kubectl(control, "replace", "-f", "-", data=json.dumps(wanted))
    print(f"Session {session}: applied {revision}, waiting for it to become ready", flush=True)
    deadline = time.monotonic() + timeout
    while True:
        current = cluster.control()
        need(current is not None, "the control Deployment disappeared while starting")
        check_owner(current, session)
        if is_ready(current):
            break
        need(time.monotonic() < deadline,
             f"not ready after {timeout}s ({condition(current) or 'no reason reported'}). "
             "The session is left in place; `check` shows why")
        time.sleep(pause)
    print(f"Ready: https://{doc['ingress']['host']}")
    print("For a worker profile, target Kubernetes, use:")
    print(f"  image    {doc['registry']['repository']}")
    print(f"  version  {revision}@{digests['worker']}")
    print("  and set CPU and memory: the namespace default is small")


def reasons(pod):
    """Why containers are not running, by reason only: messages can repeat settings."""
    status = pod.get("status") or {}
    found = [status["reason"]] if status.get("reason") else []
    for entry in (status.get("initContainerStatuses") or []) + (
            status.get("containerStatuses") or []):
        for state in (entry.get("state") or {}, entry.get("lastState") or {}):
            waiting, ended = state.get("waiting"), state.get("terminated")
            if waiting and waiting.get("reason") != "PodInitializing":
                found.append(f"{entry['name']}: {waiting.get('reason')}")
            if ended and ended.get("exitCode"):
                found.append(f"{entry['name']}: {ended.get('reason')} (exit {ended['exitCode']})")
    return list(dict.fromkeys(found))


def running_digests(pod):
    found = {}
    for entry in (pod.get("status") or {}).get("containerStatuses") or []:
        match = DIGEST.search(entry.get("imageID") or "")
        found[entry["name"]] = match[0] if match else None
    return found


def check(doc, config, revision, digests, session):
    cluster = Cluster(doc, config)
    current = cluster.control()
    need(current is not None, "no session is running")
    labels = check_owner(current, session)
    problems = []

    def report(good, text):
        print(("ok    " if good else "WRONG ") + text)
        if not good:
            problems.append(text)

    report(labels.get("orbit.revision") == revision,
           f"revision {labels.get('orbit.revision')}")
    report(is_ready(current), "control is ready" if is_ready(current)
           else f"control is not ready ({condition(current) or 'no reason reported'})")
    selector = ",".join(f"{k}={v}" for k, v in doc["ingress"]["backend"]["selector"].items())
    pods = cluster.items(doc["namespaces"]["control"], "pods", "-l", selector)
    report(len(pods) == 1, f"{len(pods)} control pod(s)")
    for pod in pods:
        actual = running_digests(pod)
        for name in ("web", "api", "launcher"):
            report(actual.get(name) == digests[name], f"{name} runs {actual.get(name)}")
        for reason in reasons(pod):
            print("note  " + reason)
    workers = cluster.items(doc["namespaces"]["workload"], "pods", "-l", WORKER_SELECTOR)
    print(f"      {len(workers)} worker pod(s)")
    for pod in workers:
        name, actual = pod["metadata"]["name"], running_digests(pod).get("worker")
        report(actual == digests["worker"], f"{name} runs {actual}")
        for reason in reasons(pod):
            print(f"note  {name} {reason}")
    need(not problems, f"{len(problems)} check(s) failed")


def workers_left(operator):
    """Names of what still runs in the workload namespace, whoever started it."""
    return [item["kind"].lower() + "/" + item["metadata"]["name"] for item in
            operator.items(operator.doc["namespaces"]["workload"], "deployments,pods")]


def remove(doc, config, operator_config, session, confirm, timeout=120, pause=3):
    check_session(session)
    need(confirm == session, "repeat the session name in --confirm")
    cluster, operator = installer(doc, config), Cluster(doc, operator_config)
    current = cluster.control()
    need(current is not None, "no session is running")
    check_owner(current, session)
    left = workers_left(operator)
    need(not left, "stop these in ORBIT first: " + ", ".join(left))
    # Foreground: the Deployment stays readable until its pods are gone. kubectl must not
    # wait itself; that needs `list`, which this access does not have.
    cluster.kubectl(doc["namespaces"]["control"], "delete", "deployment",
                    doc["installation"]["deployment"], "--cascade=foreground", "--wait=false")
    deadline = time.monotonic() + timeout
    while True:
        now = cluster.control()
        if now is None:
            break
        need(now["metadata"]["uid"] == current["metadata"]["uid"],
             "another control Deployment has appeared; leaving it alone")
        need(time.monotonic() < deadline, f"still stopping after {timeout}s; run `check` later")
        time.sleep(pause)
    left = workers_left(operator)
    need(not left, "removed, but a worker started meanwhile: " + ", ".join(left))
    print(f"Removed session {session}. Its database schema orbit_{session} and images are kept.")


# ------------------------------------------------------------------------------ CLI


def parser():
    top = argparse.ArgumentParser(prog="orbit_tenant.py", description=__doc__.split("\n\n")[0])
    commands = top.add_subparsers(dest="command", required=True)

    def command(name, text, *options):
        sub = commands.add_parser(name, help=text, description=text)
        for option in options:
            sub.add_argument(option, required=True, **HELP.get(option, {}))
        return sub

    made = command("build", "Build the images of one commit. Changes no cluster.", "--rev")
    made.add_argument("--out", help="new or empty folder outside any checkout")
    made.add_argument("--docker-context", help="docker context to build with")
    for name, text, extra in (
            ("render", "Print the manifest. Changes no cluster.", ()),
            ("deploy", "Create or update the session and wait for it.", ("--kubeconfig",))):
        sub = command(name, text, "--contract", "--images", "--session", "--access-group", *extra)
        sub.add_argument("--jwks-url", help="signing keys, if not at <issuer>/keys")
        sub.add_argument("--psql-image", default=PSQL_IMAGE, help="image with psql, by digest")
        if name == "deploy":
            sub.add_argument("--timeout", type=int, default=300, help="seconds to wait")
    command("check", "Compare what runs with the image list. Read-only.",
            "--contract", "--images", "--session", "--operator-kubeconfig")
    command("remove", "Delete an idle session. Keeps its database and images.",
            "--contract", "--session", "--confirm", "--kubeconfig", "--operator-kubeconfig")
    return top


HELP = {
    "--rev": {"help": "full 40-character commit"},
    "--contract": {"help": "the tenant's public contract (JSON)"},
    "--images": {"help": "images.json written by build"},
    "--session": {"help": "session name; also names the database schema"},
    "--access-group": {"help": "group in the sign-in token whose members become Owner. This is "
                               "not the contract's accessGroup"},
    "--kubeconfig": {"help": "the tenant's short-lived installer access"},
    "--operator-kubeconfig": {"help": "platform access, used for reading only"},
    "--confirm": {"help": "the session name again"},
}


def main(argv=None):
    args = parser().parse_args(argv)
    try:
        if args.command == "build":
            build(args.rev, args.out, args.docker_context)
            return 0
        doc = load_contract(args.contract)
        if args.command == "remove":
            remove(doc, args.kubeconfig, args.operator_kubeconfig, args.session, args.confirm)
            return 0
        revision, digests = load_images(args.images)
        if args.command == "check":
            check(doc, args.operator_kubeconfig, revision, digests, args.session)
            return 0
        options = {"jwks_url": args.jwks_url, "psql_image": args.psql_image}
        if args.command == "render":
            print(json.dumps(manifest(doc, revision, digests, args.session, args.access_group,
                                      **options), indent=2))
        else:
            deploy(doc, args.kubeconfig, revision, digests, args.session, args.access_group,
                   timeout=args.timeout, **options)
        return 0
    except Refused as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
