"""Offline tests: a real Git repository, stand-ins for docker and kubectl, no cluster."""

import contextlib
import copy
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))
import orbit_tenant as tenant  # noqa: E402

SAMPLE = Path(__file__).with_name("contract.example.json")
REVISION = "a" * 40
DIGESTS = {name: "sha256:" + str(i) * 64 for i, name in enumerate(tenant.COMPONENTS, 1)}
INSTALLER = "system:serviceaccount:demo-control:installer"

# Holds one Deployment in a file. Lists only for the platform's access, as the cluster does.
KUBECTL = '''#!{python} -B
import json, os, sys
home = os.environ["FAKE"]
state = json.load(open(home + "/state.json"))
args = sys.argv[1:]
with open(home + "/calls", "a") as log: log.write(json.dumps(args) + "\\n")
def save(): json.dump(state, open(home + "/state.json", "w"))
def fail(text): sys.stderr.write(text + "\\n"); sys.exit(1)
if "KUBECONFIG" in os.environ: fail("the default configuration leaked in")
if args[:1] != ["--kubeconfig"] or args[2:4] != ["--context", "example-cluster"]: fail("implicit cluster")
operator = args[1].endswith("operator")
ns, verb, rest = args[7], args[8], args[9:]
live = state.get("control")
if verb == "auth": print(state["user"], end="")
elif verb == "get" and rest[0] == "service": print(json.dumps({{"spec": {{"selector": state["selector"]}}}}))
elif verb == "get" and rest[:2] == ["deployment", "control"]:
    if live and state.get("ends") is not None:
        state["ends"] -= 1
        if state["ends"] < 0: live = state["control"] = None
        save()
    if live: print(json.dumps(live))
elif verb == "get":
    if not operator: fail("Error from server (Forbidden): cannot list resource")
    print(json.dumps({{"items": state["lists"].get(ns, [])}}))
elif operator: fail("the platform access may only read")
elif verb in ("create", "replace"):
    new = json.load(sys.stdin)
    if verb == "replace" and new["metadata"].get("resourceVersion") != live["metadata"]["resourceVersion"]:
        fail("Error from server (Conflict)")
    new["metadata"].update(uid="u1", resourceVersion="2", generation=2)
    new["status"] = state["status"]
    state["control"] = new; save()
elif verb == "delete": state["ends"] = 2; save()
else: fail("unexpected " + verb)
'''
READY = {"observedGeneration": 2, "replicas": 1, "updatedReplicas": 1, "availableReplicas": 1}


def contract():
    return json.loads(SAMPLE.read_text())


def render(doc=None, **changes):
    values = {"revision": REVISION, "digests": DIGESTS, "session": "s1", "access_group": "staff"}
    return tenant.manifest(doc or contract(), **{**values, **changes})


def container(deployment, name):
    pod = deployment["spec"]["template"]["spec"]
    return next(c for c in pod["initContainers"] + pod["containers"] if c["name"] == name)


def env(item):
    return {e["name"]: e.get("value", e.get("valueFrom")) for e in item["env"]}


def oci(path, architecture="arm64", media=tenant.MANIFEST_TYPE, images=1, damage=False):
    """A small OCI archive. Returns its manifest digest."""
    blobs = {}

    def add(raw):
        digest = "sha256:" + hashlib.sha256(raw).hexdigest()
        blobs["blobs/sha256/" + digest[7:]] = raw
        return {"digest": digest, "size": len(raw)}

    layer = add(b"layer")
    config = add(json.dumps({"os": "linux", "architecture": architecture}).encode())
    found = add(json.dumps({"schemaVersion": 2, "mediaType": media, "config": config,
                            "layers": [layer]}).encode())
    if damage:
        blobs["blobs/sha256/" + config["digest"][7:]] = b"{}"
    blobs["index.json"] = json.dumps({"manifests": [found] * images}).encode()
    with tarfile.open(path, "w") as archive:
        for name, raw in blobs.items():
            info = tarfile.TarInfo(name)
            info.size = len(raw)
            archive.addfile(info, io.BytesIO(raw))
    return found["digest"]


class Case(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.out = io.StringIO()
        output = contextlib.redirect_stdout(self.out)
        output.__enter__()
        self.addCleanup(output.__exit__, None, None, None)

    def refuses(self, pattern, call, *args, **options):
        with self.assertRaisesRegex(tenant.Refused, pattern):
            call(*args, **options)

    def stub(self, name, text):
        tools = self.root / "bin"
        tools.mkdir(exist_ok=True)
        (tools / name).write_text(text)
        (tools / name).chmod(0o755)
        patch = mock.patch.dict(os.environ, {
            "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}", "FAKE": str(self.root),
            "KUBECONFIG": "/nonexistent/default"})
        patch.start()
        self.addCleanup(patch.stop)


class Manifest(Case):
    def test_it_fits_what_the_tenant_may_install(self):
        made = render()
        pod = made["spec"]["template"]["spec"]
        self.assertEqual((made["kind"], made["metadata"]["name"], made["metadata"]["namespace"]),
                         ("Deployment", "control", "demo-control"))
        # The selector can never change, so it holds no session or revision.
        self.assertEqual(made["spec"]["selector"]["matchLabels"], {"app": "control"})
        self.assertEqual(made["spec"]["template"]["metadata"]["labels"]["app"], "control")
        self.assertEqual((made["spec"]["replicas"], made["spec"]["strategy"]),
                         (1, {"type": "Recreate"}))
        for item in pod["initContainers"] + pod["containers"]:
            with self.subTest(item["name"]):
                self.assertRegex(item["image"], r"@sha256:[0-9a-f]{64}$")
                self.assertTrue(item["securityContext"]["runAsNonRoot"])
                self.assertTrue(item["securityContext"]["readOnlyRootFilesystem"])
                self.assertFalse(item["securityContext"]["allowPrivilegeEscalation"])
                self.assertEqual(item["securityContext"]["capabilities"], {"drop": ["ALL"]})
                self.assertEqual(set(item["resources"]), {"requests", "limits"})
        self.assertEqual(pod["securityContext"]["seccompProfile"], {"type": "RuntimeDefault"})
        self.assertEqual(container(made, "web")["securityContext"]["runAsUser"], 1000)
        volumes = {v["name"] for v in pod["volumes"]}
        mounts = {m["name"] for c in pod["initContainers"] + pod["containers"]
                  for m in c["volumeMounts"]}
        self.assertEqual(volumes, mounts)

    def test_only_the_launcher_can_reach_the_kubernetes_api(self):
        made = render()
        pod = made["spec"]["template"]["spec"]
        self.assertFalse(pod["automountServiceAccountToken"])
        holders = [c["name"] for c in pod["initContainers"] + pod["containers"]
                   if any(m["name"] == "provisioner" for m in c["volumeMounts"])]
        self.assertEqual(holders, ["launcher"])
        mount = next(m for m in container(made, "launcher")["volumeMounts"]
                     if m["name"] == "provisioner")
        self.assertEqual(mount["mountPath"], "/var/run/secrets/kubernetes.io/serviceaccount")

    def test_secrets_are_references_and_reach_only_who_needs_them(self):
        made = render()
        for name, users in {"binding-database": {"prepare", "api"}, "binding-oidc": {"api"}}.items():
            pod = made["spec"]["template"]["spec"]
            found = {c["name"] for c in pod["initContainers"] + pod["containers"]
                     if name in json.dumps(c)}
            self.assertEqual(found, users)
        api = env(container(made, "api"))
        self.assertNotIn("ORBIT_MASTER_KEY", api)
        for name in ("api", "launcher"):
            self.assertNotIn("ORBIT_LAUNCHER_TOKEN", env(container(made, name)))
        self.assertEqual(api["KEY_SOURCE"], {"secretKeyRef": {"name": "binding-oidc",
                                                             "key": "cookie"}})

    def test_sign_in_and_database_settings(self):
        api = env(container(render(session="blue"), "api"))
        self.assertEqual(json.loads(api["ORBIT_OIDC_GROUP_ROLES"]), {"staff": "owner"})
        self.assertNotIn("demo-members", json.dumps(api))
        self.assertIn("groups", api["ORBIT_OIDC_SCOPES"].split())
        self.assertEqual(api["ORBIT_OIDC_REQUIRE_MAPPED_GROUP"], "true")
        self.assertEqual(api["ORBIT_OIDC_JWKS_URL"], "https://idp.example.test/keys")
        self.assertEqual(api["PGOPTIONS"], "-c search_path=orbit_blue")
        self.assertEqual(api["ORBIT_DATABASE_SSLMODE"], "verify-full")
        self.assertLess(int(api["ORBIT_DB_MAX_CONNECTIONS"]), 5)
        self.assertEqual(env(container(render(session="blue"), "prepare"))["ORBIT_SCHEMA"],
                         "orbit_blue")
        self.assertEqual(api["ORBIT_WORKER_API_URL"],
                         "http://control.demo-control.svc.cluster.local:8080")
        self.assertEqual(api["ORBIT_IMAGE_TAG"], f"{REVISION}@{DIGESTS['worker']}")
        self.assertEqual(api["ORBIT_LAUNCHER_TARGET"], "kubernetes")

    def test_loopback_services_are_probed_from_inside(self):
        for name in ("api", "launcher"):
            item = container(render(), name)
            for probe in ("startupProbe", "readinessProbe", "livenessProbe"):
                self.assertIn("exec", item[probe])
        self.assertIn("/readyz", container(render(), "api")["readinessProbe"]["exec"]["command"][-1])

    def test_quota_session_group_and_digest_are_checked(self):
        small = contract()
        small["quota"]["limits.memory"] = "1Gi"
        self.refuses("limits.memory does not fit", render, small)
        for session in ("", "Blue", "a-b", "1a", "x" * 21, "a;drop"):
            self.refuses("session name", render, session=session)
        for group in ("", " staff", "a\nb"):
            self.refuses("sign-in service", render, access_group=group)
        self.refuses("by digest", render, psql_image="postgres:17")


class Inputs(Case):
    def contract_with(self, change):
        doc = contract()
        change(doc)
        path = self.root / "contract.json"
        path.write_text(json.dumps(doc))
        return path

    def test_contracts_that_cannot_work_are_refused(self):
        self.assertEqual(tenant.load_contract(SAMPLE), contract())
        cases = {
            "TenantContract v2": lambda d: d.update(apiVersion="platform.example/v1"),
            "domainRegistered": lambda d: d["readiness"].update(domainRegistered=False),
            "binding database": lambda d: d["readiness"]["bindings"].update(database=False),
            "/auth/callback": lambda d: d["identity"].update(redirectURI="https://x.test/cb"),
            "does not take": lambda d: d["registry"].update(platform="linux/amd64"),
            "verified TLS": lambda d: d["database"].update(mode="require"),
            "separate namespaces": lambda d: d["namespaces"].update(workload="demo-control"),
            "incomplete": lambda d: d.pop("ingress"),
        }
        for message, change in cases.items():
            with self.subTest(message):
                self.refuses(message, tenant.load_contract, self.contract_with(change))
        self.refuses("cannot read the contract", tenant.load_contract, self.root / "none")

    def test_image_lists_are_complete_and_pinned(self):
        path = self.root / "images.json"
        good = {"revision": REVISION, "platform": "linux/arm64",
                "images": {n: {"digest": d} for n, d in DIGESTS.items()}}
        path.write_text(json.dumps(good))
        self.assertEqual(tenant.load_images(path), (REVISION, DIGESTS))
        for message, change in {
            "no commit": lambda d: d.update(revision="main"),
            "must name": lambda d: d["images"].pop("worker"),
            "sha256 digest": lambda d: d["images"]["web"].update(digest="latest"),
            "not for": lambda d: d.update(platform="linux/amd64"),
        }.items():
            bad = copy.deepcopy(good)
            change(bad)
            path.write_text(json.dumps(bad))
            self.refuses(message, tenant.load_images, path)

    def test_archives_follow_the_stagers_rules(self):
        path = self.root / "image.tar"
        self.assertEqual(oci(path), tenant.archive_digest(path))
        for message, options in {"not a linux/arm64": {"architecture": "amd64"},
                                 "not an OCI image": {"media": "other"},
                                 "expected one image": {"images": 2},
                                 "does not match": {"damage": True}}.items():
            oci(path, **options)
            self.refuses(message, tenant.archive_digest, path)
        path.write_bytes(b"no archive")
        self.refuses("not a readable OCI archive", tenant.archive_digest, path)


class Build(Case):
    def setUp(self):
        super().setUp()
        self.repo = self.root / "repo"
        (self.repo / "deploy/docker").mkdir(parents=True)
        self.git("init", "-q")
        dockerfile = self.repo / "deploy/docker/launcher.Dockerfile"
        dockerfile.write_text("FROM scratch\n")
        self.old = self.commit()
        dockerfile.write_text("ARG TARGETARCH\n")
        (self.repo / "source").write_text("committed")
        self.revision = self.commit()
        (self.repo / "source").write_text("uncommitted")
        patch = mock.patch.object(tenant, "ROOT", self.repo)
        patch.start()
        self.addCleanup(patch.stop)
        self.stub("docker", f"""#!{sys.executable} -B
import json, os, sys
sys.path[:0] = [{str(Path(__file__).parent)!r}]
sys.dont_write_bytecode = True
from test_orbit_tenant import oci
args = sys.argv[1:]
source = open(args[-1] + "/source").read()
with open(os.environ["FAKE"] + "/calls", "a") as log: log.write(json.dumps([source, args]) + "\\n")
oci(next(a for a in args if a.startswith("type=oci"))[len("type=oci,dest="):])
""")

    def git(self, *args):
        return subprocess.check_output(["git", "-c", "user.name=Test", "-c",
                                        "user.email=test@example.org", "-c",
                                        "commit.gpgsign=false", *args], cwd=self.repo,
                                       text=True).strip()

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-qm", "change")
        return self.git("rev-parse", "HEAD")

    def test_it_builds_the_commit_and_not_the_working_tree(self):
        record = tenant.build(self.revision, self.root / "out", "example")
        calls = [json.loads(line) for line in (self.root / "calls").read_text().splitlines()]
        self.assertEqual(len(calls), 4)
        for source, args in calls:
            self.assertEqual(source, "committed")
            self.assertEqual(args[:2], ["--context", "example"])
            self.assertIn("--provenance=false", args)
        self.assertEqual(tenant.load_images(record)[0], self.revision)
        self.assertEqual(record.parent.stat().st_mode & 0o777, 0o700)

    def test_it_refuses_a_loose_revision_or_folder(self):
        for revision in ("main", "HEAD", self.revision[:12], ""):
            self.refuses("full 40-character", tenant.build, revision, self.root / "out")
        self.refuses("not in this repository", tenant.build, "b" * 40, self.root / "out")
        self.refuses("amd64-only launcher", tenant.build, self.old, self.root / "out")
        self.refuses("outside any Git", tenant.build, self.revision, self.repo / "out")
        (self.root / "used").mkdir()
        (self.root / "used/file").write_text("")
        self.refuses("new or empty", tenant.build, self.revision, self.root / "used")
        self.assertFalse((self.root / "calls").exists())


class Session(Case):
    def setUp(self):
        super().setUp()
        self.stub("kubectl", KUBECTL.format(python=sys.executable))
        self.access, self.operator = self.root / "installer", self.root / "operator"
        for path in (self.access, self.operator):
            path.write_text("")
            path.chmod(0o600)
        self.state(user=INSTALLER, selector={"app": "control"}, status=READY, lists={})

    def state(self, **values):
        path = self.root / "state.json"
        current = json.loads(path.read_text()) if path.exists() else {}
        current.update(values)
        path.write_text(json.dumps(current))
        return current

    def calls(self):
        path = self.root / "calls"
        return [json.loads(line)[8:] for line in path.read_text().splitlines()]

    def deploy(self, session="s1", **options):
        tenant.deploy(contract(), self.access, REVISION, DIGESTS, session, "staff",
                      **{"timeout": 0, "pause": 0, **options})

    def check(self, session="s1"):
        tenant.check(contract(), self.operator, REVISION, DIGESTS, session)

    def remove(self, session="s1", confirm=None, timeout=5):
        tenant.remove(contract(), self.access, self.operator, session, confirm or session,
                      timeout=timeout, pause=0)

    def pod(self, name, digests, kind="Pod", **status):
        return {"kind": kind, "metadata": {"name": name}, "status": {
            "containerStatuses": [{"name": c, "imageID": f"registry.example.test/a@{d}"}
                                  for c, d in digests.items()], **status}}

    def test_deploy_creates_then_updates_its_own_session(self):
        self.deploy()
        self.deploy()
        verbs = [call[0] for call in self.calls()]
        self.assertEqual((verbs.count("create"), verbs.count("replace")), (1, 1))
        self.assertIn("https://orbit.apps.example.test", self.out.getvalue())
        self.assertIn(f"{REVISION}@{DIGESTS['worker']}", self.out.getvalue())

    def test_deploy_leaves_other_sessions_and_deployments_alone(self):
        self.deploy()
        self.refuses("session 's1' is running", self.deploy, "s2")
        self.state(control={"metadata": {"labels": {"app": "control"}}})
        self.refuses("not created by this script", self.deploy)
        self.assertNotIn("replace", [call[0] for call in self.calls()])

    def test_deploy_uses_only_the_tenants_private_access(self):
        self.state(user="kubernetes-admin")
        self.refuses("not the tenant's installer access", self.deploy)
        self.state(user=INSTALLER)
        self.access.chmod(0o644)
        self.refuses("readable only by you", self.deploy)
        self.access.chmod(0o600)
        (self.root / ".git").mkdir()
        self.refuses("outside any Git checkout", self.deploy)
        self.assertNotIn("create", [call[0] for call in self.calls()])

    def test_deploy_reports_why_it_is_not_ready(self):
        self.state(status={"conditions": [{"type": "ReplicaFailure", "status": "True",
                                           "reason": "FailedCreate", "message": "private"}]})
        with self.assertRaises(tenant.Refused) as caught:
            self.deploy()
        self.assertIn("ReplicaFailure: FailedCreate", str(caught.exception))
        self.assertNotIn("private", str(caught.exception))

    def test_an_old_ready_status_does_not_count(self):
        self.state(status={**READY, "observedGeneration": 1})
        self.refuses("not ready", self.deploy)

    def test_check_compares_what_runs(self):
        self.refuses("no session", self.check)
        self.deploy()
        control = {name: DIGESTS[name] for name in ("web", "api", "launcher")}
        good = {"demo-control": [self.pod("control-1", control)],
                "demo-work": [self.pod("w1", {"worker": DIGESTS["worker"]})]}
        self.state(lists=good)
        self.check()
        self.assertNotIn("WRONG", self.out.getvalue())
        bad = copy.deepcopy(good)
        bad["demo-work"][0] = self.pod("w1", {"worker": DIGESTS["api"]})
        bad["demo-control"][0]["status"]["containerStatuses"][1]["state"] = {
            "waiting": {"reason": "CrashLoopBackOff", "message": "private"}}
        self.state(lists=bad)
        self.refuses("1 check", self.check)
        self.assertIn("api: CrashLoopBackOff", self.out.getvalue())
        self.assertNotIn("private", self.out.getvalue())
        self.state(lists={**good, "demo-control": []})
        self.refuses("1 check", self.check)

    def test_remove_waits_for_workers_and_never_lists_as_the_tenant(self):
        self.deploy()
        self.refuses("--confirm", self.remove, confirm="other")
        self.state(lists={"demo-work": [self.pod("w1", {}, kind="Deployment")]})
        self.refuses("stop these in ORBIT first: deployment/w1", self.remove)
        self.assertNotIn("delete", [call[0] for call in self.calls()])
        self.state(lists={})
        self.remove()
        delete = next(call for call in self.calls() if call[0] == "delete")
        self.assertEqual(delete[1:3], ["deployment", "control"])
        self.assertIn("--wait=false", delete)
        self.assertIn("--cascade=foreground", delete)
        self.assertIsNone(self.state()["control"])

    def test_remove_leaves_another_session_alone(self):
        self.deploy()
        self.refuses("leaving it alone", self.remove, "s2")
        self.assertNotIn("delete", [call[0] for call in self.calls()])


class CommandLine(Case):
    def test_render_needs_no_tools_and_errors_are_one_line(self):
        images = self.root / "images.json"
        images.write_text(json.dumps({"revision": REVISION, "platform": "linux/arm64",
                                      "images": {n: {"digest": d} for n, d in DIGESTS.items()}}))
        args = ["render", "--contract", str(SAMPLE), "--images", str(images),
                "--access-group", "staff", "--session"]
        with mock.patch.dict(os.environ, {"PATH": ""}):
            self.assertEqual(tenant.main([*args, "s1"]), 0)
        self.assertEqual(json.loads(self.out.getvalue()), render())
        with contextlib.redirect_stderr(io.StringIO()) as errors:
            self.assertEqual(tenant.main([*args, "Not Valid"]), 1)
        self.assertRegex(errors.getvalue(), re.compile(r"\AERROR: .+\n\Z"))


if __name__ == "__main__":
    unittest.main()
