import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from source_delta_observer import Limits, SourceDeltaObserver


class ObserverTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.outer = Path(self.temp.name) / "work"
        self.outer.mkdir()
        self.retained = self.outer / "retained"
        self.root = self.retained / "quench-eval-fixture"
        self.root.mkdir(parents=True)
        (self.root / "app.py").write_text("original private source")
        (self.root / "delete.mjs").write_text("old")

    def observer(self, limits=Limits()):
        observer = SourceDeltaObserver(self.outer, limits=limits)
        self.addCleanup(observer.close)
        return observer

    def test_baseline_delta_and_ignored_artifacts_no_disclosure(self):
        observer = self.observer()
        first = observer.observe(1)
        self.assertEqual(first["status"], "complete")
        self.assertEqual(first["baseline_files"], 2)
        self.assertIsNone(first["first_delta"])
        (self.root / "target").mkdir()
        (self.root / "target" / "generated.py").write_text("artifact")
        (self.root / "trace.log").write_text("not source")
        self.assertEqual(observer.observe(2)["last_boundary_delta"], {"changed": 0,"added": 0,"deleted": 0})
        # Actual shell-side write, not classification from shell command text.
        subprocess.run([sys.executable,"-c","from pathlib import Path; Path('app.py').write_text('new content'); Path('new.mjs').write_text('new'); Path('delete.mjs').unlink()"], cwd=self.root, check=True)
        observed = observer.observe(3)
        change = observed["first_delta"]
        self.assertEqual(change["forwarded_request_index"], 3)
        self.assertEqual({k:change[k] for k in ("changed","added","deleted")}, {"changed":1,"added":1,"deleted":1})
        self.assertLessEqual(change["not_before_ms"],change["observed_ms"])
        final=observer.finish()
        self.assertEqual(final["terminal_delta"],{"changed":1,"added":1,"deleted":1})
        self.assertEqual(final["first_delta"],change)
        dump=json.dumps(final)
        for private in ("app.py","new.mjs","delete.mjs","original private source","new content",str(self.root)):
            self.assertNotIn(private,dump)

    def test_symlink_hardlink_fifo_fail_unknown_without_reading(self):
        observer=self.observer();observer.observe(1)
        outside=Path(self.temp.name)/"outside.py";outside.write_text("secret")
        os.symlink(outside,self.root/"link.py")
        os.symlink(Path(self.temp.name),self.root/"linkdir")
        os.link(outside,self.root/"hard.py")
        os.mkfifo(self.root/"fifo.py")
        report=observer.observe(2)
        self.assertEqual(report["status"],"unknown")
        self.assertEqual(report["issues"]["symlinks"],2)
        self.assertEqual(report["issues"]["hardlinks"],1)
        self.assertEqual(report["issues"]["nonregular"],1)
        self.assertIsNone(report["last_boundary_delta"])
        for name in ("link.py","linkdir","hard.py","fifo.py"): (self.root/name).unlink()
        (self.root/"app.py").write_text("changed")
        report=observer.observe(3)
        self.assertTrue(report["first_delta"]["unknown_prior"])
        self.assertEqual(report["first_delta"]["changed"],1)
        self.assertEqual(observer.finish()["terminal_delta"]["changed"],1)

    def test_limits_ambiguous_baseline_never_repins(self):
        observer=self.observer(Limits(file_bytes=1))
        baseline=observer.observe(1)
        self.assertEqual(baseline["status"],"unknown")
        self.assertIsNone(baseline["baseline_files"])
        self.assertGreater(baseline["issues"]["limits"],0)
        for name in ("app.py","delete.mjs"): (self.root/name).write_text("x")
        self.assertIsNone(observer.observe(2)["first_delta"])
        self.assertIsNone(observer.finish()["terminal_delta"])

    def test_candidate_chain_replacement_fails_closed(self):
        observer=self.observer();observer.observe(1)
        self.root.rename(self.retained/"old")
        self.root.mkdir();(self.root/"app.py").write_text("fake")
        report=observer.observe(2)
        self.assertEqual(report["status"],"unknown")
        self.assertIsNone(report["last_boundary_delta"])
        self.assertIsNone(report["first_delta"])
        # Even restoring the same originally pinned name cannot reactivate an
        # observer after an identity-change boundary.
        (self.root/"app.py").unlink(); self.root.rmdir()
        (self.retained/"old").rename(self.root)
        self.assertIsNone(observer.observe(3)["last_boundary_delta"])
        self.assertIsNone(observer.finish()["terminal_delta"])

    def test_multiple_candidate_roots_fail_closed_once(self):
        extra=self.retained/"quench-eval-extra";extra.mkdir()
        observer=self.observer()
        self.assertEqual(observer.observe(1)["status"],"unknown")
        extra.rmdir()
        self.assertIsNone(observer.observe(2)["baseline_files"])
        self.assertIsNone(observer.finish()["terminal_delta"])

    def test_terminal_only_delta_and_active_candidate_skip(self):
        observer=self.observer();observer.observe(1)
        (self.root/"new.py").write_text("new")
        report=observer.finish()
        self.assertEqual(report["first_delta"]["boundary"],"terminal")
        self.assertIsNone(report["first_delta"]["forwarded_request_index"])
        self.assertEqual(report["terminal_delta"]["added"],1)
        second=self.observer();second.observe(1)
        self.assertIsNone(second.finish(candidate_stopped=False)["terminal_delta"])

if __name__ == "__main__":
    unittest.main()
