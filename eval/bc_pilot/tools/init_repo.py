#!/usr/bin/env python3
"""Materialize inputs/task.json (`repo_tar_gz_b64` or `base_files`) into ./repo."""

from __future__ import annotations

import base64
import io
import json
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path


def extract_repo(data: dict, repo_dir: Path) -> None:
    if repo_dir.exists():
        shutil.rmtree(repo_dir)
    repo_dir.mkdir(parents=True, exist_ok=True)

    tar_b64 = data.get("repo_tar_gz_b64")
    if isinstance(tar_b64, str) and tar_b64.strip():
        raw = base64.b64decode(tar_b64)
        with tarfile.open(fileobj=io.BytesIO(raw), mode="r:gz") as tf:
            root = repo_dir.resolve()
            for member in tf.getmembers():
                target = (repo_dir / member.name).resolve()
                if root != target and root not in target.parents:
                    raise SystemExit(f"refusing unsafe tar path: {member.name}")
            tf.extractall(repo_dir)
        return

    base_files = data.get("base_files", {})
    if not isinstance(base_files, dict) or not base_files:
        raise SystemExit("inputs/task.json missing repo_tar_gz_b64 or base_files")
    for rel, content in base_files.items():
        dst = repo_dir / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_text(str(content), encoding="utf-8")


def main() -> int:
    task_path = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("inputs/task.json")
    repo_dir = Path(sys.argv[2]) if len(sys.argv) > 2 else Path("repo")
    data = json.loads(task_path.read_text(encoding="utf-8"))
    extract_repo(data, repo_dir)

    gitignore = repo_dir / ".gitignore"
    if gitignore.exists():
        gi_text = gitignore.read_text(encoding="utf-8", errors="replace")
        if "target/" not in gi_text and "/target" not in gi_text:
            gitignore.write_text(gi_text.rstrip("\n") + "\ntarget/\n", encoding="utf-8")
    else:
        gitignore.write_text("target/\n", encoding="utf-8")

    if not (repo_dir / "Cargo.lock").exists():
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
