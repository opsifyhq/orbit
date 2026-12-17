"""Namespace-only private trust rehearsal with synthetic TLS servers and a fixed worker."""

import json
import subprocess as sp
import tempfile
from contextlib import ExitStack
from pathlib import Path

import lifecycle as lab
from fixed_release import fixed
from probe import credential, probe

name, k, run, check = lab.ns, lab.k, lab.run, lab.check
host = name + "-tls"
bundle = name + "-trust"
server = """const fs=require('fs'),https=require('https')
for (const [i,id] of ['old','new','wrong','expired'].entries()) {
  https.createServer({key:fs.readFileSync('/tls/'+id+'.key'),cert:fs.readFileSync('/tls/'+id+'.crt')},(req,res)=>{
    if (fs.existsSync('/tls/expected')) {
      const digest = require('crypto').createHash('sha256').update(req.headers['private-token'] || '').digest('hex')
      if (req.url !== '/api/v4/user' || digest !== fs.readFileSync('/tls/expected','utf8')) {
        res.writeHead(403)
        return res.end()
      }
    }
    res.setHeader('content-type','text/plain')
    res.end(req.url.startsWith('/repo/info/refs')?'1111111111111111111111111111111111111111\\trefs/heads/main\\n':'ok')
  }).listen(8443+i,'0.0.0.0')
}
"""


def certificates(directory, expired=True):
    def generate(*args):
        run(["openssl", *args])

    roots = {}
    material = {}
    for index in ["old", "new", "wrong"] + (["expired"] if expired else []):
        ca = "new" if index in ("wrong", "expired") else index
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
            *(
                ["-not_before", "200101000000Z", "-not_after", "200102000000Z"]
                if index == "expired"
                else ["-days", "1"]
            ),
            "-extfile",
            leaf + ".ext",
            "-out",
            leaf + ".crt",
        )
        if index == "expired":
            result = sp.run(
                ["openssl", "x509", "-in", leaf + ".crt", "-checkend", "0", "-noout"],
                capture_output=True,
                check=False,
                timeout=10,
            )
            check(
                result.returncode == 1 and b"will expire" in result.stdout,
                "expected expired leaf",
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
                for port in (8443, 8444, 8445, 8446)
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
    for port, allowed in zip([8443, 8444, 8445, 8446], outcomes + [False], strict=True):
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
                        for s in (
                            "certificate",
                            "issuer",
                            "subject name",
                            "error setting certificate",
                        )
                    ),
                    "expected certificate refusal",
                )
    lab.report("verified Git and HTTPS trust " + str(outcomes))


def exercise():
    uid = create("Secret", bundle, stringData={"roots.pem": roots["old"]})
    values = fixed()
    values["caCertificates"] = {
        "enabled": True,
        "secretName": bundle,
        "key": "roots.pem",
    }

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
    values.setdefault("worker", {}).update(enabled=True, token=issued)
    apply("upgrade")
    lab.verify(marker)
    clients = [credential(host, port) for port in range(8443, 8447)]

    def verify(outcomes):
        connections(outcomes)
        for client, expected in zip(clients, outcomes + [False], strict=True):
            probe(client, expected)
        lab.report("verified API GitLab probes")

    verify([True, False, False])
    for step, pem, outcomes in [
        ("overlap", roots["old"] + roots["new"], [True, True, False]),
        ("malformed", "INVALID CA\n", [False, False, False]),
        ("new", roots["new"], [False, True, False]),
    ]:
        current = json.loads(run(k + ["get", "secret", bundle, "-o", "json"]))
        check(current["metadata"]["uid"] == uid, "bundle ownership")
        current["stringData"] = {"roots.pem": pem}
        run(k + ["replace", "-f", "-"], json.dumps(current))
        if step == "overlap":
            verify([True, False, False])
        values["podAnnotations"] = {"orbit.io/trust-revision": step}
        apply("upgrade")
        lab.verify(marker)
        verify(outcomes)


if __name__ == "__main__":
    with ExitStack() as cleanup:
        directory = Path(cleanup.enter_context(tempfile.TemporaryDirectory()))
        roots, material = certificates(directory)
        lab.cycle(exercise)
    lab.report("PASS trust")
