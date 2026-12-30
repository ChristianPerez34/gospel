"""Run with python3 scripts/test_build.py after bun install."""

from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


class BuildTest(unittest.TestCase):
    def test_only_publish_checked_output(self):
        repo = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts").mkdir()
            for name in ["package.json", "scripts/build.mjs"]:
                shutil.copy(repo / name, root / name)
            (root / "node_modules").symlink_to(repo / "node_modules", target_is_directory=True)
            (root / "tsconfig.json").write_text('{"compilerOptions":{"types":[]}}')
            (root / "index.html").write_text('<script type="module" src="/main.ts"></script>')

            def build(source):
                (root / "main.ts").write_text(source)
                return subprocess.run(["bun", "run", "build"], cwd=root, capture_output=True, text=True)

            result = build("console.log(1)")
            self.assertEqual(result.returncode, 0, result.stderr)
            index = root / "dist/index.html"
            good = index.read_bytes()
            for source, diagnostic in [
                ('const n: number = "bad"; console.log(n)', "TS2322"),
                ('import "./missing.js"', "missing.js"),
            ]:
                result = build(source)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(diagnostic, result.stdout + result.stderr)
                self.assertEqual(index.read_bytes(), good)
                self.assertFalse(list(root.glob(".dist-*")))


if __name__ == "__main__":
    unittest.main()
