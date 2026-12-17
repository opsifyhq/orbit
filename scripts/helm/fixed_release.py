"""Shared helpers for isolated fixed-worker drills with lifecycle.py arguments."""

import base64
import json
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
    return values


def apply(verb, values, wait=True):
    lab.preflight(values)
    cmd = lab.h + [verb, lab.ns, str(lab.args.package), "-f", "-"]
    lab.run(cmd + (["--wait"] if wait else []), json.dumps(values), 340)
