"""Run with python3 scripts/test_gh_read.py. Uses a fake gh executable."""

import os
from pathlib import Path
import stat
import subprocess
import tempfile
import time
import unittest


class GhReadTest(unittest.TestCase):
    def run_read(self, root, *args, sleep="0", timeout="2"):
        bin_dir = root / "bin"
        bin_dir.mkdir(exist_ok=True)
        gh = bin_dir / "gh"
        gh.write_text(
            "#!/bin/sh\n"
            "sleep \"$FAKE_GH_SLEEP\"\n"
            "echo \"gh $*\"\n"
        )
        gh.chmod(gh.stat().st_mode | stat.S_IXUSR)
        env = os.environ.copy()
        env.update(
            PATH=f"{bin_dir}:{os.environ['PATH']}",
            FAKE_GH_SLEEP=sleep,
            GOSPEL_GH_READ_TIMEOUT=timeout,
        )
        script = Path(__file__).resolve().with_name("gh_read.py")
        return subprocess.run(
            ["python3", str(script), *args], env=env, capture_output=True, text=True
        )

    def test_fast_supported_read_passes_through(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_read(Path(tmp), "pr", "status")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("gh pr status", result.stdout)

    def test_slow_read_times_out(self):
        with tempfile.TemporaryDirectory() as tmp:
            started = time.monotonic()
            result = self.run_read(Path(tmp), "run", "list", sleep="4", timeout="0.2")
            self.assertEqual(result.returncode, 124)
            self.assertLess(time.monotonic() - started, 2)
            self.assertIn("timed out", result.stderr)

    def test_mutation_is_rejected_without_running_gh(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_read(Path(tmp), "pr", "merge", "1")
            self.assertEqual(result.returncode, 2)
            self.assertIn("unsupported read operation", result.stderr)
            self.assertEqual(result.stdout, "")

    def test_watch_is_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_read(Path(tmp), "pr", "checks", "1", "--watch")
            self.assertEqual(result.returncode, 2)
            self.assertIn("deliberate watcher", result.stderr)

    def test_watch_text_in_a_read_query_is_allowed(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_read(Path(tmp), "search", "issues", "watch")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("gh search issues watch", result.stdout)


if __name__ == "__main__":
    unittest.main()
