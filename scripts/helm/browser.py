"""Loopback web smoke test. Use lifecycle.py arguments and Playwright Chromium."""

import base64
import json
import os
import secrets

from playwright.sync_api import sync_playwright
import lifecycle as lab


def exercise():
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
    lab.preflight(values)
    for verb in ("install", "upgrade"):
        lab.run(
            lab.h + [verb, lab.ns, str(lab.args.package), "--wait", "-f", "-"],
            json.dumps(values),
            300,
        )
    lab.verify()
    proc, origin = lab.forward("web", 80)
    try:
        with sync_playwright() as pw:
            browser = pw.chromium.launch(executable_path=os.getenv("CHROMIUM_PATH"))
            for width in (360, 1280):
                page = browser.new_page(
                    viewport={"width": width, "height": 800}, service_workers="block"
                )
                page.route(
                    "**/*",
                    lambda route: (
                        route.continue_()
                        if route.request.url.startswith(origin + "/")
                        else route.abort()
                    ),
                )
                for path in ("/documentation", "/work"):
                    response = page.goto(origin + path)
                    lab.check(
                        response.ok and page.url.startswith(origin + path),
                        "navigation " + path,
                    )
                    page.locator("main").first.wait_for()
                    lab.check(
                        page.evaluate(
                            "document.documentElement.scrollWidth <= innerWidth"
                        ),
                        "overflow " + path,
                    )
                    lab.check(
                        page.evaluate("fetch('/api/v1/agents').then(r=>r.ok)"),
                        "proxy failed",
                    )
                    lab.report(f"{width} {path} and same-origin API passed")
                page.close()
            browser.close()
    finally:
        proc.terminate()
        proc.wait(timeout=10)


if __name__ == "__main__":
    lab.cycle(exercise)
