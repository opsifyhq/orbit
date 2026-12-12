#!/usr/bin/env python3
"""Check reviewed release evidence for the tagged tree. Makes no network calls."""
import json
from pathlib import Path
import re
import subprocess
import sys


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def validate(record, tag, previous, opencode):
    require(record.get("version") == tag, "Evidence version mismatch")
    require(re.fullmatch(r"[a-f0-9]{40}", record.get("revision", "")), "Missing tested commit")
    require(record.get("opencode") == opencode, "Harness version mismatch")
    require(previous and previous != tag and record.get("upgradeFrom") == previous,
            "Upgrade evidence must cover the previous stable release")
    for mode in ("fresh", "upgrade"):
        run = record.get(mode, {})
        require(run.get("environment") == "live", f"{mode} needs a live run")
        require(re.fullmatch(r"https://github\.com/[\w.-]+/[\w.-]+/(?:issues|pull)/[1-9]\d*(?:#[\w-]+)?",
                             run.get("report", "")), f"{mode} needs a redacted GitHub evidence link")
        for check in ("testsPassed", "pendingApprovalRecovered", "rejectionBlocked",
                      "cancellationBlocked", "directCliDisabled", "remoteDiffVerified"):
            require(run.get(check) is True, f"{mode} missing {check}")
        require(type(run.get("matchingPrs")) is int and run["matchingPrs"] == 1,
                f"{mode} must have exactly one matching PR")
    require(record["fresh"]["report"] != record["upgrade"]["report"],
            "Link separate reports or sections for fresh and upgrade")


def check(tag):
    require(re.fullmatch(r"v\d+\.\d+\.\d+(?:-[\w.-]+)?", tag), "Expected release tag")
    path = Path("release-evidence") / (tag + ".json")
    require(path.is_file(), f"Missing {path}. See docs/guide/github-support.md")
    tags = git("tag", "--merged", "HEAD", "--sort=-version:refname").splitlines()
    previous = next((t for t in tags if t != tag and re.fullmatch(r"v\d+\.\d+\.\d+", t)), None)
    record = json.loads(path.read_text())
    validate(record, tag, previous, json.loads(Path("versions.json").read_text())["opencode"]["version"])
    revision = record["revision"]
    git("merge-base", "--is-ancestor", revision, "HEAD")
    changes = git("diff", "--name-only", revision, "HEAD", "--", ".", ":(exclude)" + str(path))
    require(not changes, "Candidate changed after testing. Re-run both journeys on the release tree.")
    print("Release evidence is complete for", tag)


if __name__ == "__main__":
    try:
        check(sys.argv[1])
    except (ValueError, KeyError, TypeError, IndexError, AttributeError, subprocess.CalledProcessError) as err:
        sys.exit(f"GitHub journey gate failed. {err}")
