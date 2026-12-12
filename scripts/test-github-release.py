"""Offline regression for the release-tag gate using a disposable tag history."""
from pathlib import Path
import json
import subprocess
import sys
import tempfile
import unittest

CHECK = Path(__file__).with_name("check-github-release.py").resolve()


class ReleaseGate(unittest.TestCase):
    def test_only_the_tested_tree_with_two_live_reports_can_ship(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)

            def git(*args):
                return subprocess.check_output(["git", "-c", "user.name=Test",
                    "-c", "user.email=test@example.org", *args], cwd=root, text=True).strip()

            def accepted():
                result = subprocess.run([sys.executable, CHECK, "v2.0.0"],
                                        cwd=root, capture_output=True)
                return result.returncode == 0

            git("init", "-q")
            git("commit", "--allow-empty", "-m", "previous")
            git("tag", "v1.0.0")
            (root / "versions.json").write_text('{"opencode":{"version":"2.3.0"}}')
            git("add", ".")
            git("commit", "-m", "candidate")
            self.assertFalse(accepted())
            run = dict(environment="live", matchingPrs=1, testsPassed=True,
                       pendingApprovalRecovered=True, rejectionBlocked=True,
                       cancellationBlocked=True, directCliDisabled=True, remoteDiffVerified=True)
            url = "https://github.com/example/test/issues/1#"
            record = dict(version="v2.0.0", revision=git("rev-parse", "HEAD"), opencode="2.3.0",
                          upgradeFrom="v1.0.0", fresh=dict(run, report=url+"fresh"),
                          upgrade=dict(run, report=url+"upgrade"))
            file = root / "release-evidence/v2.0.0.json"
            file.parent.mkdir()
            for field, value in [("matchingPrs", 2), ("environment", "stub"),
                                 ("pendingApprovalRecovered", False), ("report", url+"fresh")]:
                changed = dict(record, upgrade={**record["upgrade"], field: value})
                file.write_text(json.dumps(changed))
                self.assertFalse(accepted(), field)
            file.write_text(json.dumps(record))
            git("add", ".")
            git("commit", "-m", "evidence")
            git("tag", "v2.0.0")
            self.assertTrue(accepted())
            (root / "worker").write_text("changed")
            git("add", ".")
            git("commit", "-m", "untested change")
            self.assertFalse(accepted())


if __name__ == "__main__":
    unittest.main()
