"""Loopback web smoke test. Use lifecycle.py arguments and Playwright Chromium."""

import os

from playwright.sync_api import sync_playwright
import lifecycle as lab
from fixed_release import apply, fixed


def exercise():
    values = fixed()
    for verb in ("install", "upgrade"):
        apply(verb, values)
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
