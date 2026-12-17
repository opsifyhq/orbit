"""Disposable TLS edge and PKCE issuer. Run with the fixed lifecycle flags."""

import base64
import hashlib
import json
import os
import re
import secrets
import socket
import ssl
import subprocess as sp
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

import lifecycle as lab
import trust
from fixed_release import apply, fixed
from playwright.sync_api import sync_playwright


def verify_tls(port, ca):
    ctx = ssl.create_default_context(cadata=ca)
    for name in (trust.host, "other.invalid"):
        with socket.create_connection(("127.0.0.1", port), timeout=5) as conn:
            try:
                with ctx.wrap_socket(conn, server_hostname=name):
                    lab.check(name == trust.host, "wrong host trusted")
            except ssl.SSLCertVerificationError as exc:
                lab.check(
                    name != trust.host and exc.verify_code == 62,
                    "unexpected TLS refusal",
                )


def session(page, expected):
    for _ in range(75):
        if page.evaluate("!!localStorage.getItem('orbit.access_token')") == expected:
            return
        page.wait_for_timeout(200)
    raise RuntimeError("session transition failed")


def exercise():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    origin = f"https://{trust.host}:{port}"
    issuer = f"https://{trust.host}:8443"
    gate = secrets.token_hex(24)
    values = fixed()
    values["auth"] = {
        "mode": "oidc",
        "dev": {"allowAnonymous": False},
        "oidc": {
            "issuer": issuer,
            "audience": "trial",
            "clientId": "trial",
            "defaultRole": "operator",
            "jwksUrl": issuer + "/keys",
            "redirectUri": origin + "/auth/callback",
        },
    }
    values["platform"].update(publicBaseUrl=origin, corsOrigins=origin)
    values["caCertificates"] = {
        "enabled": True,
        "secretName": trust.bundle,
        "key": "roots.pem",
    }
    trust.create("Secret", trust.bundle, stringData={"roots.pem": roots["old"]})
    trust.material = {k: v for k, v in material.items() if k.startswith("old.")}
    trust.material["config"] = json.dumps(
        {"origin": origin, "issuer": issuer, "gate": gate, "backend": lab.ns + "-web"}
    )
    trust.server = Path(__file__).with_name("proxy-fixture.cjs").read_text()
    rendered = lab.run(
        lab.h
        + [
            "template",
            lab.ns,
            str(lab.args.package),
            "-f",
            "-",
            "--show-only",
            "templates/web.yaml",
        ],
        json.dumps(values),
    )
    image = re.search(r'^\s+image: "([^"]+)"', rendered, re.MULTILINE)[1]
    trust.deploy_server(image)
    apply("install", values)

    def check_origin():
        proc, api = lab.forward("api", 8080)
        try:
            from urllib.request import Request

            req = Request(
                api + "/api/v1/auth/oidc/config",
                headers={
                    "X-Forwarded-Host": "spoof.invalid",
                    "X-Forwarded-Proto": "http",
                    "Forwarded": "host=spoof.invalid;proto=http",
                },
            )
            with lab.http.open(req, timeout=10) as res:
                lab.check(
                    json.load(res)["redirectUri"] == origin + "/auth/callback",
                    "spoofed callback",
                )
        finally:
            proc.terminate()
            proc.wait(timeout=10)

    check_origin()
    apply("upgrade", values)
    check_origin()
    proc = sp.Popen(
        lab.k
        + ["port-forward", "--address=127.0.0.1", "svc/" + trust.host, f"{port}:8443"],
        stdout=sp.DEVNULL,
        stderr=sp.DEVNULL,
    )
    try:
        for _ in range(30):
            try:
                verify_tls(port, roots["old"])
                break
            except ConnectionRefusedError:
                time.sleep(0.5)
        else:
            raise RuntimeError("proxy unavailable")
        lab.report("verified CA and refused wrong host")
        pem = lab.run(
            ["openssl", "x509", "-in", str(directory / "old.crt"), "-pubkey", "-noout"]
        )
        der = sp.check_output(
            ["openssl", "pkey", "-pubin", "-outform", "DER"], input=pem.encode()
        )
        pin = base64.b64encode(hashlib.sha256(der).digest()).decode()
        with sync_playwright() as pw:
            browser = pw.chromium.launch(
                executable_path=os.getenv("CHROMIUM_PATH"),
                args=[
                    "--no-proxy-server",
                    "--host-resolver-rules=MAP " + trust.host + " 127.0.0.1",
                    "--ignore-certificate-errors-spki-list=" + pin,
                ],
            )
            for width in (360, 1280):
                page = browser.new_page(
                    viewport={"width": width, "height": 800}, service_workers="block"
                )
                page.set_default_timeout(15000)
                page.route(
                    "**/*",
                    lambda r: (
                        r.continue_(
                            headers={
                                **r.request.headers,
                                "x-trial": gate,
                                "x-forwarded-host": "spoof.invalid",
                                "x-forwarded-proto": "http",
                                "forwarded": "host=spoof.invalid;proto=http",
                            }
                        )
                        if r.request.url.startswith(origin + "/")
                        else r.abort()
                    ),
                )
                page.goto(origin + "/login")
                lab.check(
                    page.evaluate("fetch('/api/v1/me').then(r=>r.status)") == 401,
                    "anonymous access",
                )
                page.get_by_role("button", name="Continue with single sign-on").click()
                page.wait_for_url(origin + "/auth/callback**")
                session(page, True)
                lab.check(not page.context.cookies(), "unexpected browser cookie")
                for path in ("/documentation", "/work"):
                    response = page.goto(origin + path)
                    page.locator("main").first.wait_for()
                    lab.check(
                        response.ok
                        and page.url.startswith(origin + path)
                        and page.evaluate(
                            "document.documentElement.scrollWidth <= innerWidth"
                        ),
                        "navigation",
                    )
                lab.report(f"{width} signed in and rendered both views")
                lab.check(
                    page.evaluate(
                        Path(__file__).with_name("proxy-browser.js").read_text()
                    ),
                    "route or stream check",
                )
                page.get_by_role(
                    "button",
                    name=re.compile(
                        "^Account:" if width == 360 else "operator", re.IGNORECASE
                    ),
                ).first.click()
                page.get_by_text("Sign out", exact=True).first.click()
                session(page, False)
                page.close()
                lab.report(
                    f"{width} blocked private paths, reconnected stream and signed out"
                )
            browser.close()
    finally:
        proc.terminate()
        proc.wait(timeout=10)


if __name__ == "__main__":
    with ExitStack() as stack:
        trust.cleanup = stack
        directory = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        roots, material = trust.certificates(directory, expired=False)
        lab.cycle(exercise)
