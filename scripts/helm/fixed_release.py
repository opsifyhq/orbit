"""Shared helpers for isolated fixed-worker drills with lifecycle.py arguments."""

import base64
import json
import os
import secrets

import lifecycle as lab


def fixed():
    values = {
        "namespaceOnly": True,
        "auth": {"dev": {"allowAnonymous": False, "token": lab.token}},
        "ingress": {"enabled": False},
        "platform": {"seedDemo": False, "seedWorkerProfile": False},
        "launcher": {"enabled": False, "admissionPolicy": {"enabled": False}},
        "postgresql": {"password": secrets.token_hex(16)},
        "secrets": {"masterKey": base64.b64encode(secrets.token_bytes(32)).decode()},
    }
    if lab.args.preloaded:
        values["imagePullPolicy"] = "Never"
    for component, image in [
        ("postgresql", lab.args.postgres_image),
        ("nats", lab.args.nats_image),
    ]:
        if image:
            values.setdefault(component, {})["image"] = image
    registry = os.environ.get("ORBIT_HELM_TEST_REGISTRY")
    tag = os.environ.get("ORBIT_HELM_TEST_TAG")
    if registry or tag:
        lab.check(
            registry and tag and lab.args.preloaded,
            "preloaded registry and tag required together",
        )
        values["imageRegistry"] = registry
        for part in ("api", "web", "worker"):
            values.setdefault(part, {})["tag"] = tag
    return values


def apply(verb, values, wait=True):
    lab.preflight(values)
    cmd = lab.h + [verb, lab.ns, str(lab.args.package), "-f", "-"]
    return lab.run(cmd + (["--wait"] if wait else []), json.dumps(values), 340)
