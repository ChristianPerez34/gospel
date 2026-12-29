"""Read-only checkout diagnostics. Compare against the locally known origin/dev."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess


def git(*args, cwd=None):
    return subprocess.check_output(
        ["git", "--no-optional-locks", *args], cwd=cwd
    ).decode(errors="surrogateescape").rstrip("\n")


def changes(root, *, include_ignored=False):
    ignored = "--ignored=matching" if include_ignored else "--ignored=no"
    entries = git("status", "--porcelain=v1", "-z", "--no-renames", ignored,
                  "--untracked-files=normal", cwd=root).split("\0")
    counts = []
    for name, count in [
        ("tracked", sum(bool(entry) and not entry.startswith(("??", "!!")) for entry in entries)),
        ("untracked", sum(entry.startswith("??") for entry in entries)),
        ("ignored outside node_modules/dist", sum(
            entry.startswith("!!") and entry[3:] not in ("node_modules/", "dist/")
            for entry in entries
        )),
    ]:
        if count:
            counts.append(f"{count} {name}")
    return ", ".join(counts)


def doctor(root, base):
    branch = git("branch", "--show-current")
    print(f"{root} · {branch or 'detached'} @ {git('rev-parse', '--short', 'HEAD')}")
    print(f"Working tree: {changes(root) or 'clean'} · {shutil.disk_usage(root).free / 2**30:.1f} GiB free")
    ahead, behind = git("rev-list", "--left-right", "--count", f"HEAD...{base}").split()
    print(f"Relative to origin/dev: {ahead} ahead, {behind} behind")
    issues = []
    if branch == "dev" and int(behind):
        issues.append("stale dev: inspect divergence before starting work")

    for name in ("pre-commit", "pre-push"):
        hook = Path(git("rev-parse", "--git-path", f"hooks/{name}"))
        print(f"{name}: {hook}")
        if not hook.is_file():
            issues.append(f"missing {hook}")
        elif not os.access(hook, os.X_OK):
            issues.append(f"not executable: {hook}")
        elif hook.resolve() != (root / ".githooks" / name).resolve():
            issues.append(f"custom {name}: verify chaining to .githooks/{name}")

    missing = [tool for tool in ("bun", "cargo", "cargo-clippy", "rustfmt", "spock", "z3")
               if not shutil.which(tool)]
    print("Missing verification tools:", ", ".join(missing) or "none")
    deps = root / "node_modules/.bin"
    installed = all(os.access(deps / tool, os.X_OK) for tool in ("biome", "tsc", "vitest", "vite"))
    print("Local dependencies:", "binaries present" if installed else "incomplete; run bun install")
    for issue in issues:
        print("Review:", issue)
    return int(bool(issues or missing or not installed))


def report(root, base):
    target = os.environ.get("CARGO_TARGET_DIR")
    shared = Path(target).resolve() if target else None
    print("CARGO_TARGET_DIR:", shared or "unset; check historical cache users before retirement")
    records = git("worktree", "list", "--porcelain", "-z").split("\0\0")
    for index, record in enumerate(filter(None, records)):
        fields = dict(item.partition(" ")[::2] for item in record.split("\0"))
        path = Path(fields["worktree"])
        branch = fields.get("branch", "detached").removeprefix("refs/heads/")
        flags = [name for name in ("locked", "prunable", "bare") if name in fields]
        if index == 0 or path == root or branch in ("dev", "main", "master"):
            flags.append("primary/current/integration")
        if shared and (shared == path or path in shared.parents):
            flags.append("active Cargo target")
        if (path / "src-tauri/target").exists():
            flags.append("Cargo cache")
        try:
            if not path.is_dir() or "HEAD" not in fields or "prunable" in fields:
                raise ValueError
            integrated = git("rev-list", "--count", f"{base}..{fields['HEAD']}") == "0"
            dirty = changes(path, include_ignored=True)
            if dirty:
                flags.append(dirty)
            if "detached" in fields:
                flags.append("detached")
            state = "integrated" if integrated else "not integrated"
            if integrated and not flags:
                flags.append("review candidate (inspect ignored files and confirm PR)")
        except (ValueError, OSError, subprocess.CalledProcessError):
            state = "unknown; preserve"
        print(f"{str(path)!r} · {branch} · {state} · {', '.join(flags) or 'preserve'}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worktrees", action="store_true")
    args = parser.parse_args()
    try:
        root = Path(git("rev-parse", "--show-toplevel"))
        os.chdir(root)
        base = git("rev-parse", "--verify", "refs/remotes/origin/dev^{commit}")
        print(f"Local origin/dev @ {base[:12]} (no fetch)")
        raise SystemExit(report(root, base) if args.worktrees else doctor(root, base))
    except (OSError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"Cannot inspect checkout; verify Git and origin/dev: {error}") from error
