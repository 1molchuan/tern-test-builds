#!/usr/bin/env python3
"""Carries source mtimes across CI's restored Cargo cache (.github/workflows/tern.yml).

    tools/build/cache-mtimes.py record   # after a successful build
    tools/build/cache-mtimes.py apply    # after restoring the cache, before building

A fresh checkout dates every file now. Checksum freshness (.cargo/config.toml) spares
rustc's own inputs, but Cargo still goes by mtime for a build script's `rerun-if-changed`
files (rerun when one is newer than the script's last run) and for a path package whose
build script names none (rerun when its newest file's mtime differs at all). Each rerun
rebuilds its package and everything above it: for Tern, nearly all of it.

`record` writes each tracked file's index entry (mode and blob) and mtime, and every
directory's mtime, to target/source-tree.json, which the cache saves. `apply` gives each
file whose entry is unchanged its recorded mtime back, and each directory too unless a
path below it was removed (only a directory's own mtime shows that). Changed and added
files keep the checkout's, newer than any build script's last run. `apply` does nothing
without a record, or when a Cargo manifest, Cargo.lock, Cargo config or the toolchain
changed: the build may then reach a build script whose last run predates the record, so
every watched input keeps counting as changed.
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RECORD = ROOT / "target" / "source-tree.json"
# Paths whose change may change what the build reaches.
GRAPH = re.compile(r"(^|/)Cargo\.(toml|lock)$|^\.cargo/|^rust-toolchain\.toml$")


def index() -> dict[str, str]:
    """Each tracked path's `<mode> <blob> <stage>` in the git index."""
    out = subprocess.run(
        ["git", "ls-files", "-s", "-z"], cwd=ROOT, check=True, capture_output=True
    ).stdout
    entries = {}
    for line in out.split(b"\0"):
        if line:
            meta, path = line.split(b"\t", 1)
            entries[os.fsdecode(path)] = meta.decode()
    return entries


def directories() -> list[str]:
    """The checkout's directories ("." for its root), .git and target aside."""
    found = ["."]
    for parent, names, _ in os.walk(ROOT):
        if Path(parent) == ROOT:
            names[:] = [name for name in names if name not in (".git", "target")]
        found.extend(os.path.relpath(os.path.join(parent, name), ROOT) for name in names)
    return found


def mtime(path: str) -> int:
    return os.lstat(ROOT / path).st_mtime_ns


def set_mtime(path: str, ns: int) -> None:
    os.utime(ROOT / path, ns=(ns, ns), follow_symlinks=False)


def record() -> None:
    files = {
        path: [meta, mtime(path)]
        for path, meta in index().items()
        if os.path.lexists(ROOT / path)
    }
    dirs = {path: mtime(path) for path in directories()}
    RECORD.parent.mkdir(exist_ok=True)
    RECORD.write_text(json.dumps({"files": files, "dirs": dirs}))


def apply() -> None:
    # Ours before a Linux leg's container makes it as root, for `record`.
    RECORD.parent.mkdir(exist_ok=True)
    if not RECORD.exists():
        print(f"no {RECORD.relative_to(ROOT)}: keeping the checkout's mtimes")
        return
    then = json.loads(RECORD.read_text())
    files: dict[str, list] = then["files"]
    now = index()
    differ = {
        path
        for path in now.keys() | files.keys()
        if path not in files or files[path][0] != now.get(path)
    }
    if any(GRAPH.search(path) for path in differ):
        print("the Cargo build changed since the cache was built: keeping the checkout's mtimes")
        return
    restored = 0
    for path in now.keys() - differ:
        if os.path.lexists(ROOT / path):
            set_mtime(path, files[path][1])
            restored += 1
    kept = set()
    for path in files.keys() - now.keys():
        kept.add(".")
        while path := os.path.dirname(path):
            kept.add(path)
    for path, ns in then["dirs"].items():
        if path not in kept and (ROOT / path).is_dir() and not (ROOT / path).is_symlink():
            set_mtime(path, ns)
    print(
        f"restored {restored} unchanged files' mtimes;"
        f" left {len(differ)} changed, added or removed paths as checked out"
    )


if __name__ == "__main__":
    command = sys.argv[1] if len(sys.argv) == 2 else ""
    if command == "record":
        record()
    elif command == "apply":
        apply()
    else:
        sys.exit(f"usage: {sys.argv[0]} record|apply")
