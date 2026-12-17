"""Probe the API's encrypted GitLab connection against a synthetic HTTPS service."""

import secrets
from urllib.error import HTTPError

import lifecycle as lab


def credential(host, port=8443, token=None):
    proc, api = lab.forward("api", 8080)
    try:
        row = lab.request(
            api + "/api/v1/connections",
            {
                "name": "test-" + secrets.token_hex(5),
                "connectorSlug": "gitlab",
                "config": {
                    "baseUrl": f"https://{host}:{port}/api/v4",
                    "project": "fixture/project",
                },
                "credential": token or secrets.token_hex(32),
            },
        )
        return row["id"]
    finally:
        proc.terminate()
        proc.wait(timeout=10)


def probe(connection, expected):
    proc, api = lab.forward("api", 8080)
    try:
        try:
            result = lab.request(
                api + "/api/v1/connections/" + connection + "/test", {}
            )
        except HTTPError as exc:
            lab.check(
                expected == "key" and exc.code == 500, "unexpected credential failure"
            )
            return
        lab.check(
            result["supported"]
            and result["ok"] is expected
            and result.get("status") == (200 if expected else None),
            "unexpected TLS result",
        )
    finally:
        proc.terminate()
        proc.wait(timeout=10)
