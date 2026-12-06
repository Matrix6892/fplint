#!/usr/bin/env python3
"""Capture all tracked + new non-target changes in ./repo into a unified diff file."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path


def main() -> int:
    if len(sys.argv) < 2:
        raise SystemExit("usage: save_patch.py <out_diff_path> [repo_dir]")
    out_path = Path(sys.argv[1])
    repo_dir = Path(sys.argv[2]) if len(sys.argv) > 2 else Path("repo")

    untracked = subprocess.check_output(
        ["git", "ls-files", "--others", "--exclude-standard"],
        cwd=repo_dir,
        text=True,
    ).splitlines()
    for rel in untracked:
        if rel.startswith("target/") or rel == "target" or rel == "Cargo.lock":
            continue
        subprocess.run(["git", "add", "-N", "--", rel], cwd=repo_dir, check=True)

    diff = subprocess.check_output(
        ["git", "diff", "--binary", "HEAD"],
        cwd=repo_dir,
    )
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(diff)
    print(f"PATCH_SAVED {out_path} bytes={len(diff)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
