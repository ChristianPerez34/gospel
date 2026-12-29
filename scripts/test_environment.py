"""Run with python3 scripts/test_environment.py. Uses disposable Git repositories."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class EnvironmentTest(unittest.TestCase):
    def test_stale_checkout_and_linked_worktree(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            feature = root / "linked tree"
            main = root / "main"
            main.mkdir()
            env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
            env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

            def git(*args):
                subprocess.run(["git", *args], cwd=main, env=env, check=True, capture_output=True)

            def report(cwd, *args):
                return subprocess.run(
                    ["python3", Path(__file__).resolve().with_name("environment.py"), *args],
                    cwd=cwd, env=env, capture_output=True, text=True,
                )

            git("init", "-b", "dev")
            git("config", "core.hooksPath", ".githooks")
            git("config", "user.email", "fixture@example.org")
            git("config", "user.name", "Fixture")
            git("commit", "--allow-empty", "--no-gpg-sign", "-m", "base")
            git("switch", "-c", "newer")
            git("commit", "--allow-empty", "--no-gpg-sign", "-m", "new")
            git("update-ref", "refs/remotes/origin/dev", "HEAD")
            git("switch", "dev")
            git("worktree", "add", "-b", "topic", str(feature))
            stale = report(main)
            self.assertEqual(stale.returncode, 1)
            self.assertIn("stale dev", stale.stdout)
            self.assertIn("missing .githooks/pre-push", stale.stdout)
            git("config", "core.hooksPath", "custom")
            (feature / "custom").mkdir()
            for name in ("pre-commit", "pre-push"):
                hook = feature / "custom" / name
                hook.write_text("#!/bin/sh\nexit 1\n")
                hook.chmod(0o755)
            result = report(feature)
            self.assertNotIn("stale dev", result.stdout)
            self.assertIn("custom/pre-push", result.stdout)
            self.assertIn("verify chaining", result.stdout)
            inventory = report(main, "--worktrees")
            self.assertEqual(inventory.returncode, 0, inventory.stderr)
            row = next(line for line in inventory.stdout.splitlines() if "linked tree" in line)
            self.assertIn(" · integrated · ", row)
            self.assertIn("untracked", row)
            self.assertNotIn("candidate", row)
            self.assertEqual(hook.read_text(), "#!/bin/sh\nexit 1\n")
            (main / ".git/info/exclude").write_text("custom/\n")
            inventory = report(main, "--worktrees")
            row = next(line for line in inventory.stdout.splitlines() if "linked tree" in line)
            self.assertIn("ignored outside", row)
            self.assertNotIn("candidate", row)


if __name__ == "__main__":
    unittest.main()
