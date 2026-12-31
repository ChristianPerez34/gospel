"""Exact-input cache keys and freshness checks for local quality gates."""

import hashlib
import os
from pathlib import Path
import stat
import subprocess
import sys
import time

CACHE_VERSION = "1"
VERSION_COMMANDS = [
    ["bun", "--version"],
    ["node", "--version"],
    ["python3", "--version"],
    ["cargo", "--version"],
    ["rustc", "--version"],
    ["spock", "--version"],
    ["z3", "-version"],
]
ENV_PREFIXES = ("BUN", "CARGO", "NODE", "RUST", "SPOCK", "VITE", "Z3")
DEPENDENCY_MARKERS = [
    "node_modules/.modules.yaml",
    "node_modules/.package-lock.json",
    "node_modules/.pnpm-workspace-state-v1.json",
    "node_modules/.bin/biome",
    "node_modules/.bin/tsc",
    "node_modules/.bin/vitest",
]


def command_digest(digest):
    for command in VERSION_COMMANDS:
        try:
            result = subprocess.run(
                command,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                timeout=2,
                check=False,
            )
            output = result.stdout
        except (OSError, subprocess.TimeoutExpired) as error:
            output = str(error).encode()
        digest.update(command[0].encode() + b"\0" + output + b"\0")

    for name, value in sorted(os.environ.items()):
        if name.startswith(ENV_PREFIXES):
            digest.update(name.encode() + b"=" + value.encode(errors="surrogateescape") + b"\0")


def workspace_digest(root):
    digest = hashlib.sha256()
    digest.update(CACHE_VERSION.encode() + b"\0")
    command_digest(digest)
    listing = subprocess.run(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
        cwd=root,
        stdout=subprocess.PIPE,
        check=True,
    ).stdout
    for marker in DEPENDENCY_MARKERS:
        marker_path = root / marker
        digest.update(marker.encode() + b"\0")
        if marker_path.is_file():
            digest.update(b"present\0" + marker_path.read_bytes() + b"\0")
        else:
            digest.update(b"missing\0")
    for raw_path in sorted(path for path in listing.split(b"\0") if path):
        digest.update(raw_path + b"\0")
        path = root / os.fsdecode(raw_path)
        try:
            metadata = path.lstat()
        except OSError:
            digest.update(b"missing\0")
            continue
        digest.update(str(stat.S_IMODE(metadata.st_mode)).encode() + b"\0")
        try:
            if stat.S_ISLNK(metadata.st_mode):
                digest.update(b"link\0" + os.fsencode(os.readlink(path)) + b"\0")
            elif stat.S_ISREG(metadata.st_mode):
                digest.update(b"file\0")
                with path.open("rb") as source:
                    while chunk := source.read(1024 * 1024):
                        digest.update(chunk)
            else:
                digest.update(b"other\0")
        except OSError as error:
            digest.update(b"unreadable\0" + str(error).encode() + b"\0")
    return digest.hexdigest()


def write_marker(path, key):
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(f"{path.name}.{os.getpid()}.tmp")
    temporary.write_text(f"{key}\n{int(time.time())}\n")
    os.replace(temporary, path)


def fresh(path, ttl_seconds):
    try:
        age = time.time() - path.stat().st_mtime
    except OSError:
        return False
    return 0 <= age <= ttl_seconds


def main():
    if len(sys.argv) < 2:
        raise SystemExit("expected key, fresh, or write")
    command = sys.argv[1]
    if command == "key":
        print(workspace_digest(Path.cwd()))
    elif command == "fresh" and len(sys.argv) == 4:
        raise SystemExit(0 if fresh(Path(sys.argv[2]), int(sys.argv[3])) else 1)
    elif command == "write" and len(sys.argv) == 4:
        write_marker(Path(sys.argv[2]), sys.argv[3])
    else:
        raise SystemExit(f"invalid check_cache invocation: {' '.join(sys.argv[1:])}")


if __name__ == "__main__":
    main()
