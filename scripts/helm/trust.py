"""Namespace-only private trust rehearsal with synthetic TLS servers and a fixed worker."""

import base64
import json
import secrets
import subprocess as sp
import tempfile
from contextlib import ExitStack
from pathlib import Path

import lifecycle as lab

name, k, run, check = lab.ns, lab.k, lab.run, lab.check
host = name + "-tls"
bundle = name + "-trust"
server = """const fs=require('fs'),https=require('https')
for (const [i,id] of ['old','new','wrong'].entries()) {
  https.createServer({key:fs.readFileSync('/tls/'+id+'.key'),cert:fs.readFileSync('/tls/'+id+'.crt')},(req,res)=>{
    res.setHeader('content-type','text/plain')
    res.end(req.url.startsWith('/repo/info/refs')?'1111111111111111111111111111111111111111\\trefs/heads/main\\n':'ok')
  }).listen(8443+i,'0.0.0.0')
}
"""


def certificates(directory):
    def generate(*args):
        run(["openssl", *args])

    roots = {}
    material = {}
    for index in ("old", "new", "wrong"):
        ca = "new" if index == "wrong" else index
        root = str(directory / ca)
        if ca not in roots:
            generate(
                "req",
                "-new",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=" + ca,
                "-addext",
                "basicConstraints=critical,CA:TRUE",
                "-addext",
                "keyUsage=critical,keyCertSign,cRLSign",
                "-addext",
                "subjectKeyIdentifier=hash",
                "-keyout",
                root + ".ca.key",
                "-out",
                root + ".pem",
            )
            roots[ca] = Path(root + ".pem").read_text()
        leaf = str(directory / index)
        dns = "invalid.example" if index == "wrong" else host
        generate(
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-subj",
            "/CN=" + dns,
            "-keyout",
            leaf + ".key",
            "-out",
            leaf + ".csr",
        )
        Path(leaf + ".ext").write_text(
            "subjectAltName=DNS:"
            + dns
            + "\nauthorityKeyIdentifier=keyid:always\nextendedKeyUsage=serverAuth\n"
        )
        generate(
            "x509",
            "-req",
            "-in",
            leaf + ".csr",
            "-CA",
            root + ".pem",
            "-CAkey",
            root + ".ca.key",
            "-CAcreateserial",
            "-days",
            "1",
            "-extfile",
            leaf + ".ext",
            "-out",
            leaf + ".crt",
        )
        for suffix in [".key", ".crt"]:
            material[index + suffix] = Path(leaf + suffix).read_text()
    return roots, material


def remove(kind, n, uid):
    check(
        run(k + ["get", kind, n, "-o", "jsonpath={.metadata.uid}"]) == uid,
        "resource identity changed",
    )
    run(k + ["delete", kind, n, "--timeout=60s"])


def create(kind, n, **props):
    obj = {
        "apiVersion": "v1",
        "kind": kind,
        "metadata": {"name": n, "labels": {"fixture": host}},
        **props,
    }
    current = json.loads(run(k + ["create", "-f", "-", "-o", "json"], json.dumps(obj)))
    cleanup.callback(remove, kind, n, current["metadata"]["uid"])
    return current["metadata"]["uid"]


def deploy_server(image):
    create("Secret", host, stringData=material)
    create(
        "Service",
        host,
        spec={
            "selector": {"fixture": host},
            "ports": [
                {"port": port, "name": "tls-" + str(port)}
                for port in (8443, 8444, 8445)
            ],
        },
    )
    create(
        "Pod",
        host,
        spec={
            "automountServiceAccountToken": False,
            "activeDeadlineSeconds": 600,
            "terminationGracePeriodSeconds": 1,
            "securityContext": {
                "runAsNonRoot": True,
                "runAsUser": 12001,
                "seccompProfile": {"type": "RuntimeDefault"},
            },
            "volumes": [{"name": "tls", "secret": {"secretName": host}}],
            "containers": [
                {
                    "name": "server",
                    "image": image,
                    "command": ["node", "-e", server],
                    "imagePullPolicy": "Never"
                    if lab.args.preloaded
                    else "IfNotPresent",
                    "securityContext": {
                        "readOnlyRootFilesystem": True,
                        "allowPrivilegeEscalation": False,
                        "capabilities": {"drop": ["ALL"]},
                    },
                    "volumeMounts": [
                        {"name": "tls", "mountPath": "/tls", "readOnly": True}
                    ],
                    "resources": {"limits": {"cpu": "300m", "memory": "192Mi"}},
                }
            ],
        },
    )
    run(k + ["wait", "--for=condition=Ready", "pod/" + host, "--timeout=45s"])


def connections(outcomes):
    for port, allowed in zip([8443, 8444, 8445], outcomes, strict=True):
        url = f"https://{host}:{port}/repo"
        for command in [
            ["git", "ls-remote", url],
            ["curl", "--max-time", "6", "-fsS", url],
        ]:
            result = sp.run(
                k + ["exec", "deployment/" + name + "-worker", "--", *command],
                capture_output=True,
                text=True,
                timeout=20,
                check=False,
            )
            if allowed:
                check(
                    not result.returncode
                    and ("refs/heads/main" if command[0] == "git" else "ok")
                    in result.stdout,
                    "expected trusted connection",
                )
            else:
                check(
                    result.returncode
                    and any(
                        s in result.stderr.lower()
                        for s in ("certificate", "issuer", "subject name")
                    ),
                    "expected certificate refusal",
                )
    lab.report("verified Git and HTTPS trust " + str(outcomes))


def exercise():
    uid = create("Secret", bundle, stringData={"roots.pem": roots["old"]})
    values = {
        "auth": {"dev": {"allowAnonymous": False, "token": lab.token}},
        "ingress": {"enabled": False},
        "namespaceOnly": True,
        "launcher": {"enabled": False, "admissionPolicy": {"enabled": False}},
        "secrets": {"masterKey": base64.b64encode(secrets.token_bytes(32)).decode()},
        "platform": {"seedDemo": False, "seedWorkerProfile": False},
        "caCertificates": {"enabled": True, "secretName": bundle, "key": "roots.pem"},
        "postgresql": {"password": secrets.token_hex(16)},
    }
    if lab.args.preloaded:
        values["imagePullPolicy"] = "Never"
    for component, image in [
        ("postgresql", lab.args.postgres_image),
        ("nats", lab.args.nats_image),
    ]:
        if image:
            values.setdefault(component, {})["image"] = image

    def apply(verb):
        lab.preflight(values)
        run(
            lab.h
            + [
                verb,
                name,
                str(lab.args.package.resolve()),
                "--wait",
                "--timeout",
                "240s",
                "-f",
                "-",
            ],
            json.dumps(values),
            300,
        )

    apply("install")
    image = json.loads(run(k + ["get", "deployment", name + "-web", "-o", "json"]))[
        "spec"
    ]["template"]["spec"]["containers"][0]["image"]
    deploy_server(image)
    marker, issued = lab.verify()
    values["worker"] = {"enabled": True, "token": issued}
    apply("upgrade")
    lab.verify(marker)
    connections([True, False, False])
    for step, pem, outcomes in [
        ("overlap", roots["old"] + roots["new"], [True, True, False]),
        ("new", roots["new"], [False, True, False]),
    ]:
        current = json.loads(run(k + ["get", "secret", bundle, "-o", "json"]))
        check(current["metadata"]["uid"] == uid, "bundle ownership")
        current["stringData"] = {"roots.pem": pem}
        run(k + ["replace", "-f", "-"], json.dumps(current))
        if step == "overlap":
            connections([True, False, False])
        values["podAnnotations"] = {"orbit.io/trust-revision": step}
        apply("upgrade")
        lab.verify(marker)
        connections(outcomes)


if __name__ == "__main__":
    with ExitStack() as cleanup:
        directory = Path(cleanup.enter_context(tempfile.TemporaryDirectory()))
        roots, material = certificates(directory)
        lab.cycle(exercise)
    lab.report("PASS trust")
