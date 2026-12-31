"""Run with python3 scripts/test_watch_pr_checks.py. Uses a fake gh executable."""

import os
from pathlib import Path
import stat
import subprocess
import tempfile
import time
import unittest


class WatchPrChecksTest(unittest.TestCase):
    def run_watcher(self, root, *prs, sleep="0"):
        bin_dir = root / "bin"
        bin_dir.mkdir(exist_ok=True)
        gh = bin_dir / "gh"
        gh.write_text(
            "#!/bin/sh\n"
            "sleep \"$FAKE_GH_SLEEP\"\n"
            "echo \"checks for $3\"\n"
            "[ \"$3\" != 13 ]\n"
        )
        gh.chmod(gh.stat().st_mode | stat.S_IXUSR)
        env = os.environ.copy()
        env.update(PATH=f"{bin_dir}:{os.environ['PATH']}", FAKE_GH_SLEEP=sleep)
        script = Path(__file__).resolve().with_name("watch-pr-checks.sh")
        return subprocess.run(
            ["sh", str(script), *prs], env=env, capture_output=True, text=True
        )

    def test_watches_independent_prs_in_parallel(self):
        with tempfile.TemporaryDirectory() as tmp:
            start = time.monotonic()
            result = self.run_watcher(Path(tmp), "101", "102", "103", sleep="1")
            elapsed = time.monotonic() - start
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            self.assertLess(elapsed, 2.5)
            for pr in ["101", "102", "103"]:
                self.assertIn(f"checks for {pr}", result.stdout)

    def test_returns_failure_after_collecting_every_watch(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_watcher(Path(tmp), "13", "14")
            self.assertEqual(result.returncode, 1, result.stderr + result.stdout)
            self.assertIn("checks for 13", result.stdout)
            self.assertIn("checks for 14", result.stdout)


if __name__ == "__main__":
    unittest.main()
