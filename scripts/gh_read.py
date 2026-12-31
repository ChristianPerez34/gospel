"""Run read-only GitHub CLI queries with a bounded wait."""

import os
import subprocess
import sys
import time

DEFAULT_TIMEOUT_SECONDS = 15.0
READ_OPERATIONS = {
    ("auth", "status"),
    ("issue", "list"),
    ("issue", "status"),
    ("issue", "view"),
    ("label", "list"),
    ("pr", "checks"),
    ("pr", "diff"),
    ("pr", "list"),
    ("pr", "status"),
    ("pr", "view"),
    ("release", "list"),
    ("release", "view"),
    ("repo", "list"),
    ("repo", "view"),
    ("run", "list"),
    ("run", "view"),
    ("search", "commits"),
    ("search", "issues"),
    ("search", "prs"),
    ("search", "repos"),
    ("status",),
    ("workflow", "list"),
    ("workflow", "view"),
}


def operation(args):
    return tuple(arg for arg in args[:2] if not arg.startswith("-"))


def timeout_seconds():
    try:
        value = float(os.environ.get("GOSPEL_GH_READ_TIMEOUT", DEFAULT_TIMEOUT_SECONDS))
    except ValueError:
        return DEFAULT_TIMEOUT_SECONDS
    return value if value > 0 else DEFAULT_TIMEOUT_SECONDS


def main(args):
    if not args or operation(args) not in READ_OPERATIONS:
        print(f"gh-read: unsupported read operation: {' '.join(operation(args))}", file=sys.stderr)
        return 2
    if operation(args) == ("run", "watch") or "--watch" in args:
        print("gh-read: use a deliberate watcher for watch operations", file=sys.stderr)
        return 2

    timeout = timeout_seconds()
    started = time.monotonic()
    try:
        result = subprocess.run(["gh", *args], timeout=timeout, check=False)
        return result.returncode
    except subprocess.TimeoutExpired:
        elapsed = time.monotonic() - started
        print(
            f"gh-read: timed out after {elapsed:.1f}s; retry explicitly or investigate GitHub connectivity",
            file=sys.stderr,
        )
        return 124
    except OSError as error:
        print(f"gh-read: unable to run gh: {error}", file=sys.stderr)
        return 127


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
