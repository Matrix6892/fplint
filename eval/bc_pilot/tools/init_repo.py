#!/usr/bin/env python3
"""Materialize inputs/task.json base_files into ./repo as a clean Git repository."""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
from pathlib import Path


def main() -> int:
    task_path = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("inputs/task.json")
    repo_dir = Path(sys.argv[2]) if len(sys.argv) > 2 else Path("repo")
    data = json.loads(task_path.read_text(encoding="utf-8"))
    base_files = data.get("base_files", {})
    if not isinstance(base_files, dict) or not base_files:
        raise SystemExit("inputs/task.json missing non-empty base_files")

    if repo_dir.exists():
        shutil.rmtree(repo_dir)
    repo_dir.mkdir(parents=True, exist_ok=True)

    for rel, content in base_files.items():
        dst = repo_dir / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_text(str(content), encoding="utf-8")

    gitignore = repo_dir / ".gitignore"
    if not gitignore.exists():
        gitignore.write_text("target/\n", encoding="utf-8")

    subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=repo_dir, check=True)
    subprocess.run(["git", "init", "-q"], cwd=repo_dir, check=True)
    subprocess.run(["git", "add", "-A"], cwd=repo_dir, check=True)
    subprocess.run(
        ["git", "-c", "user.name=bench", "-c", "user.email=bench@local", "commit", "-qm", "base"],
        cwd=repo_dir,
        check=True,
    )
    sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo_dir, text=True).strip()
    print(f"REPO_READY {repo_dir} {sha}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
