import unittest
from unittest.mock import patch
import fixture as f


def case(mode, supervised=False):
    incident = mode in ("persistent", "recoverable")
    action = supervised and incident
    success = action and mode == "recoverable"
    rows = []
    for t in range(0, 131, 5):
        changed = action and t >= 75
        rows.append(
            dict(
                at=t,
                uid="original",
                generation=1 + changed,
                observedGeneration=1 + changed,
                revision=str(1 + changed),
                available=0 if f.fault(mode, 75 if changed else 0, t, 30) else 2,
                sibling="other",
                siblingAvailable=2,
            )
        )
    effects = dict(
        incidents=["i"] if incident else [],
        calls=int(incident),
        approvals=["a"] if action else [],
        accepted=["m"] if action else [],
        dispatches=["d"] if incident else [],
        notifications=["report", "resolution"]
        if success
        else ["report"]
        if incident
        else [],
        result="recovered"
        if success
        else "escalated"
        if action
        else "reported"
        if incident
        else "quiet",
    )
    return rows, effects


class Trial(unittest.TestCase):
    def test_virtual_clock(self):
        for mode in f.MODES:
            for supervised in (False, True):
                with self.subTest(mode=mode, supervised=supervised):
                    f.score(mode, *case(mode, supervised), supervised)

    def test_invalid_evidence(self):
        for key, value in [
            ("calls", 7),
            ("accepted", ["x", "x"]),
            ("notifications", ["a", "a"]),
            ("approvals", []),
            ("result", "reported"),
            ("dispatches", []),
        ]:
            rows, effects = case("recoverable", True)
            effects[key] = value
            with self.assertRaises(ValueError):
                f.score("recoverable", rows, effects, True)
        for key, value in [
            ("uid", "replacement"),
            ("siblingAvailable", 0),
            ("available", 0),
            ("observedGeneration", 1),
            ("at", 500),
        ]:
            rows, effects = case("recoverable", True)
            rows[-1][key] = value
            with self.assertRaises(ValueError):
                f.score("recoverable", rows, effects, True)

    def test_no_idle_inference_or_early_recovery(self):
        rows, effects = case("transient")
        effects["calls"] = 1
        with self.assertRaises(ValueError):
            f.score("transient", rows, effects)
        rows, effects = case("recoverable", True)
        with self.assertRaises(ValueError):
            f.score("recoverable", rows[:-4], effects, True)

    def test_restricted_and_owned(self):
        obj = f.deployment(
            "trial", "example.invalid/busybox@sha256:" + "a" * 64, "persistent", 30
        )
        pod = obj["spec"]["template"]["spec"]
        self.assertFalse(pod["automountServiceAccountToken"])
        self.assertEqual(obj["spec"]["replicas"], 2)
        obj["metadata"]["uid"] = "a"
        f.check_owner(obj, "trial", "a")
        with self.assertRaises(ValueError):
            f.check_owner(obj, "trial", "b")

    @patch("fixture.subprocess.run")
    def test_busy_namespace(self, run):
        run.return_value.returncode = 0
        run.return_value.stdout = '{"items":[{"kind":"Job"}]}'
        args = f.argparse.Namespace(
            disposable=True, namespace="trial", context="test", kubeconfig="unused"
        )
        with self.assertRaisesRegex(ValueError, "active"):
            f.run(args)
        run.assert_called_once()
