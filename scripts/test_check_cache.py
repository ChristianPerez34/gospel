"""Run with python3 scripts/test_check_cache.py. Uses disposable Git repositories."""

import os
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile
import unittest

from check_cache import fresh, write_marker


class CheckCacheTest(unittest.TestCase):
    def test_successful_push_gate_is_reused_and_invalidated_by_source_edit(self):
        repo_root = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            root = tmp_path / "repo"
            bin_dir = tmp_path / "bin"
            (root / "scripts").mkdir(parents=True)
            bin_dir.mkdir()
            for name in ["check.sh", "check_cache.py"]:
                shutil.copy(repo_root / "scripts" / name, root / "scripts" / name)
            (root / "source.txt").write_text("original")
            subprocess.run(["git", "init"], cwd=root, check=True, capture_output=True)

            log = tmp_path / "commands.log"
            for name in ["bun", "cargo", "node", "rustc", "spock", "z3"]:
                fake = bin_dir / name
                fake.write_text(
                    "#!/bin/sh\n"
                    "case \" $*\" in *--version*|*-version*) ;; *) echo \"$0 $*\" >> \"$FAKE_LOG\";; esac\n"
                    "exit 0\n"
                )
                fake.chmod(fake.stat().st_mode | stat.S_IXUSR)

            env = os.environ.copy()
            env.update(PATH=f"{bin_dir}:{os.environ['PATH']}", FAKE_LOG=str(log))

            def gate():
                return subprocess.run(
                    ["sh", "scripts/check.sh", "push"],
                    cwd=root,
                    env=env,
                    capture_output=True,
                    text=True,
                )

            first = gate()
            self.assertEqual(first.returncode, 0, first.stderr + first.stdout)
            first_commands = log.read_text()
            self.assertIn("bun run clippy", first_commands)
            self.assertIn("cargo test --locked", first_commands)

            log.write_text("")
            second = gate()
            self.assertEqual(second.returncode, 0, second.stderr + second.stdout)
            self.assertIn("cached push checks", second.stdout)
            self.assertEqual(log.read_text(), "")

            (root / "source.txt").write_text("changed")
            log.write_text("")
            third = gate()
            self.assertEqual(third.returncode, 0, third.stderr + third.stdout)
            self.assertIn("bun run clippy", log.read_text())

            (root / "source.txt").unlink()
            log.write_text("")
            fourth = gate()
            self.assertEqual(fourth.returncode, 0, fourth.stderr + fourth.stdout)
            self.assertIn("bun run clippy", log.read_text())

    def test_marker_freshness_expires(self):
        with tempfile.TemporaryDirectory() as tmp:
            marker = Path(tmp) / "marker"
            write_marker(marker, "key")
            self.assertTrue(fresh(marker, 60))
            old = marker.stat().st_mtime - 120
            os.utime(marker, (old, old))
            self.assertFalse(fresh(marker, 60))


if __name__ == "__main__":
    unittest.main()
