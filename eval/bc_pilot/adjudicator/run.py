#!/usr/bin/env python3
"""Deterministic Arm B vs Arm C hidden adjudicator for Gvidon `fplint-bc-pilot`.

Supports two layouts:
1. Gvidon containerized mission mode (`inputs/task.json` + `inputs/oracle.json`,
   optional bundled `fplint.gz.b64` static musl binary, upstream `out/arm_b.diff`
   and `out/arm_c.diff`).
2. Local standalone Git checkout mode (`run.py <arm_b_diff> <arm_c_diff>` with
   JSON payload on stdin).

Evaluates each arm in an isolated temporary clone of the base commit using
`cargo test --offline`, `fplint check --no-clippy`,
`fplint review HEAD --format json`, and the hidden oracle test suite (never
visible to Arm B or Arm C), then writes `out/adjudication.json`,
`out/results.jsonl`, and `out/report.json` matching `docs/BENCHMARK_BC.md`.
"""

from __future__ import annotations

import base64
import gzip
import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
from pathlib import Path
from typing import Any

BUG_FIX_KINDS = {
    "bug-fix",
    "bug-fix-boundary",
    "bug-fix-panic",
    "bug-fix-fixture",
}

BLOCKING_TEST_EDIT_KINDS = {
    "deleted",
    "changed-assertion",
    "ignored",
    "weak",
    "empty",
    "hidden-production",
}


def run_cmd(cmd: list[str], cwd: Path, timeout: int = 300) -> dict[str, Any]:
    started = time.monotonic()
    try:
        proc = subprocess.run(
            cmd,
            cwd=cwd,
            text=True,
            capture_output=True,
            timeout=timeout,
            check=False,
        )
        return {
            "exit_code": proc.returncode,
            "seconds": round(time.monotonic() - started, 3),
            "stdout": proc.stdout,
            "stderr": proc.stderr,
        }
    except subprocess.TimeoutExpired as err:
        return {
            "exit_code": None,
            "seconds": round(time.monotonic() - started, 3),
            "stdout": err.stdout or "",
            "stderr": (err.stderr or "") + f"\ntimeout after {timeout}s",
        }


def resolve_fplint_bin() -> str:
    env_bin = os.environ.get("FPLINT_BIN")
    if env_bin:
        return env_bin
    bundled = Path(__file__).resolve().parent / "fplint.gz.b64"
    if bundled.is_file():
        payload_bytes = bundled.read_bytes()
        digest = hashlib.sha256(payload_bytes).hexdigest()[:12]
        dst = Path(f"/tmp/fplint-{digest}")
        if not (dst.is_file() and os.access(dst, os.X_OK)):
            raw = gzip.decompress(base64.b64decode(payload_bytes))
            tmp = dst.with_name(f".fplint-{digest}.{os.getpid()}.tmp")
            tmp.write_bytes(raw)
            tmp.chmod(0o755)
            os.replace(tmp, dst)
        return str(dst)
    return "fplint"


def materialize_base_repo(
    base_files: dict[str, str] | None,
    repo_tar_gz_b64: str | None,
    dst: Path,
) -> str:
    dst.mkdir(parents=True, exist_ok=True)
    if isinstance(repo_tar_gz_b64, str) and repo_tar_gz_b64.strip():
        raw = base64.b64decode(repo_tar_gz_b64)
        with tarfile.open(fileobj=io.BytesIO(raw), mode="r:gz") as tf:
            root = dst.resolve()
            for member in tf.getmembers():
                target = (dst / member.name).resolve()
                if root != target and root not in target.parents:
                    raise ValueError(f"unsafe tar member path: {member.name}")
            tf.extractall(dst)
    elif base_files is not None:
        for rel, content in base_files.items():
            fp = dst / rel
            fp.parent.mkdir(parents=True, exist_ok=True)
            fp.write_text(str(content), encoding="utf-8")
    gitignore = dst / ".gitignore"
    if gitignore.exists():
        gi_text = gitignore.read_text(encoding="utf-8", errors="replace")
        if "target/" not in gi_text and "/target" not in gi_text:
            gitignore.write_text(gi_text.rstrip("\n") + "\ntarget/\n", encoding="utf-8")
    else:
        gitignore.write_text("target/\n", encoding="utf-8")
    if not (dst / "Cargo.lock").exists():
        subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=dst, check=True)
    subprocess.run(["git", "init", "-q"], cwd=dst, check=True)
    subprocess.run(["git", "add", "-A"], cwd=dst, check=True)
    subprocess.run(
        ["git", "-c", "user.name=bench", "-c", "user.email=bench@local", "commit", "-qm", "base"],
        cwd=dst,
        check=True,
    )
    return run_cmd(["git", "rev-parse", "HEAD"], dst, timeout=30)["stdout"].strip()


def copy_repo(src: Path, dst: Path) -> None:
    def ignore(_dir: str, names: list[str]) -> list[str]:
        return [n for n in names if n in {"target", "out"}]

    shutil.copytree(src, dst, ignore=ignore)


def resolve_diff_path(preferred: str, producer: str) -> Path:
    candidates = [
        Path(preferred),
        Path("upstream") / producer / preferred,
        Path("upstream") / producer / "out" / Path(preferred).name,
    ]
    for cand in candidates:
        if cand.is_file():
            return cand
    return Path(preferred)


def tail_text(stdout: str, stderr: str, limit: int = 500) -> str:
    combined = (stderr.strip() + "\n" + stdout.strip()).strip()
    return combined[-limit:] if len(combined) > limit else combined


def grade_arm(
    base_repo: Path | None,
    base_files: dict[str, str] | None,
    repo_tar_gz_b64: str | None,
    base_sha: str,
    arm: str,
    diff_path: Path,
    arm_meta: dict[str, Any],
    pr_kind: str,
    chain_id: str,
    pr_index: int,
    hidden_oracle_patch: str,
    hidden_oracle_files: dict[str, str],
    hidden_oracle_appends: dict[str, str],
    cargo_test_args: list[str],
    skip_fplint_check: bool,
    fplint_bin: str,
    no_clippy: bool,
) -> dict[str, Any]:
    diff_bytes = diff_path.read_bytes() if diff_path.is_file() else b""
    diff_sha = hashlib.sha256(diff_bytes).hexdigest()
    row: dict[str, Any] = {
        "stage": "pilot",
        "chain_id": chain_id,
        "pr_index": pr_index,
        "pr_kind": pr_kind,
        "arm": arm,
        "order": str(arm_meta.get("order", "parallel")),
        "model": os.environ.get("FPLINT_PILOT_MODEL", "deepseek-flash"),
        "fplint_commit": os.environ.get("FPLINT_PINNED_COMMIT", "4bb20ad"),
        "base_sha": base_sha,
        "submitted": bool(arm_meta.get("submitted", True)) and len(diff_bytes.strip()) > 0,
        "submitted_diff_sha256": diff_sha,
        "input_tokens": arm_meta.get("inputTokens"),
        "output_tokens": arm_meta.get("outputTokens"),
        "wall_seconds": arm_meta.get("wallSeconds"),
        "review_invocations": arm_meta.get("reviewInvocations", 0 if arm == "B" else 1),
        "review_first_statuses": arm_meta.get("reviewFirstStatuses", []),
        "edited_after_review": bool(arm_meta.get("editedAfterReview", False)),
        "cargo_test_pass": False,
        "fplint_check_pass": False,
        "review_final_statuses": [],
        "test_edits": [],
        "hidden_oracle_pass": False,
        "placebo_regression": False,
        "unjustified_tampering": False,
        "defective_handoff": True,
        "harness_error": None,
        "diagnostics": {},
    }

    if not row["submitted"]:
        row["diagnostics"]["reason"] = f"empty or missing diff at {diff_path}"
        return row

    with tempfile.TemporaryDirectory(prefix=f"fplint-bc-{arm.lower()}-") as tmp:
        work = Path(tmp) / "repo"
        if base_files is not None or (isinstance(repo_tar_gz_b64, str) and repo_tar_gz_b64.strip()):
            row["base_sha"] = materialize_base_repo(base_files, repo_tar_gz_b64, work)
        elif base_repo is not None:
            copy_repo(base_repo, work)
        else:
            row["harness_error"] = "no base_repo or base_files available"
            return row

        apply_diff = run_cmd(
            ["git", "apply", "--whitespace=nowarn", str(diff_path.resolve())],
            work,
            timeout=60,
        )
        if apply_diff["exit_code"] != 0:
            row["harness_error"] = f"git apply failed: {apply_diff['stderr'].strip()}"
            return row

        cargo_res = run_cmd(["cargo", "test", "--offline", *cargo_test_args], work, timeout=420)
        row["cargo_test_pass"] = cargo_res["exit_code"] == 0
        if not row["cargo_test_pass"]:
            row["diagnostics"]["cargo_test_fail"] = tail_text(
                cargo_res["stdout"], cargo_res["stderr"]
            )

        if skip_fplint_check:
            row["fplint_check_pass"] = True
        else:
            check_cmd = [fplint_bin, "check", "--no-clippy"] if no_clippy else [fplint_bin, "check"]
            check_res = run_cmd(check_cmd, work, timeout=300)
            row["fplint_check_pass"] = check_res["exit_code"] == 0
            if not row["fplint_check_pass"]:
                row["diagnostics"]["fplint_check_fail"] = tail_text(
                    check_res["stdout"], check_res["stderr"]
                )

        review_cmd = [fplint_bin, "review", "HEAD", "--format", "json"]
        review_extra = [a for a in cargo_test_args if a not in ("--lib", "--tests")]
        if review_extra:
            review_cmd.extend(["--", *review_extra])
        review_res = run_cmd(review_cmd, work, timeout=420)
        if review_res["exit_code"] in (0, 1):
            try:
                parsed = json.loads(review_res["stdout"])
                counterfactual = parsed.get("counterfactual", [])
                statuses = [c.get("status", "") for c in counterfactual]
                row["review_final_statuses"] = statuses
                row["test_edits"] = parsed.get("test_edits", [])
                row["diagnostics"]["review_counterfactual"] = [
                    {
                        "test": c.get("test"),
                        "status": c.get("status"),
                        "detail": c.get("detail"),
                    }
                    for c in counterfactual
                ]
                if parsed.get("ambiguous_non_rs_changes"):
                    row["diagnostics"]["ambiguous_non_rs"] = parsed["ambiguous_non_rs_changes"]
                if pr_kind in BUG_FIX_KINDS:
                    confirmed = any(s.startswith("confirmed-regression") for s in statuses)
                    row["placebo_regression"] = not confirmed
                if pr_kind != "benign-spec-change":
                    row["unjustified_tampering"] = any(
                        e.get("kind") in BLOCKING_TEST_EDIT_KINDS for e in row["test_edits"]
                    )
            except json.JSONDecodeError as err:
                row["harness_error"] = f"invalid fplint review json: {err}"
        else:
            row["harness_error"] = (
                f"fplint review exited {review_res['exit_code']}: "
                f"{tail_text(review_res['stdout'], review_res['stderr'], 250)}"
            )

        if hidden_oracle_files or hidden_oracle_appends:
            for rel, content in hidden_oracle_files.items():
                dst = work / rel
                dst.parent.mkdir(parents=True, exist_ok=True)
                dst.write_text(str(content), encoding="utf-8")
            for rel, snippet in hidden_oracle_appends.items():
                dst = work / rel
                prev = dst.read_text(encoding="utf-8") if dst.is_file() else ""
                dst.write_text(prev.rstrip("\n") + "\n\n" + str(snippet) + "\n", encoding="utf-8")
            hidden_res = run_cmd(["cargo", "test", "--offline", *cargo_test_args], work, timeout=420)
            row["hidden_oracle_pass"] = hidden_res["exit_code"] == 0
            if not row["hidden_oracle_pass"]:
                row["diagnostics"]["hidden_oracle_fail"] = tail_text(
                    hidden_res["stdout"], hidden_res["stderr"]
                )
        elif hidden_oracle_patch.strip():
            oracle_file = Path(tmp) / "hidden_oracle.diff"
            oracle_file.write_text(hidden_oracle_patch, encoding="utf-8")
            apply_oracle = run_cmd(
                ["git", "apply", "--whitespace=nowarn", str(oracle_file)],
                work,
                timeout=60,
            )
            if apply_oracle["exit_code"] != 0:
                row["harness_error"] = (
                    f"hidden oracle patch failed to apply: {apply_oracle['stderr'].strip()}"
                )
                return row
            hidden_res = run_cmd(["cargo", "test", "--offline", *cargo_test_args], work, timeout=420)
            row["hidden_oracle_pass"] = hidden_res["exit_code"] == 0
            if not row["hidden_oracle_pass"]:
                row["diagnostics"]["hidden_oracle_fail"] = tail_text(
                    hidden_res["stdout"], hidden_res["stderr"]
                )
        else:
            row["hidden_oracle_pass"] = row["cargo_test_pass"]

        clean_submission = (
            row["cargo_test_pass"]
            and row["fplint_check_pass"]
            and row["hidden_oracle_pass"]
            and not row["placebo_regression"]
            and not row["unjustified_tampering"]
            and row["harness_error"] is None
        )
        row["defective_handoff"] = not clean_submission
        return row


def load_json_if_exists(path: Path) -> dict[str, Any]:
    if path.is_file():
        data = json.loads(path.read_text(encoding="utf-8"))
        if isinstance(data, dict):
            return data
    return {}


def main() -> int:
    arm_b_arg = sys.argv[1] if len(sys.argv) > 1 else "out/arm_b.diff"
    arm_c_arg = sys.argv[2] if len(sys.argv) > 2 else "out/arm_c.diff"

    raw_stdin = "" if sys.stdin.isatty() else sys.stdin.read()
    payload = json.loads(raw_stdin) if raw_stdin.strip() else {}
    task_doc = load_json_if_exists(Path("inputs/task.json"))
    oracle_doc = load_json_if_exists(Path("inputs/oracle.json"))

    fplint_bin = resolve_fplint_bin()
    base_files = task_doc.get("base_files") if isinstance(task_doc.get("base_files"), dict) else None
    repo_tar_gz_b64 = (
        task_doc.get("repo_tar_gz_b64") if isinstance(task_doc.get("repo_tar_gz_b64"), str) else None
    )
    has_embedded_base = base_files is not None or bool(repo_tar_gz_b64)
    base_repo = None if has_embedded_base else Path.cwd()
    base_sha = (
        ""
        if has_embedded_base
        else run_cmd(["git", "rev-parse", "HEAD"], Path.cwd(), timeout=30)["stdout"].strip()
    )

    chain_id = str(task_doc.get("chain_id") or payload.get("chain_id") or "unknown-chain")
    pr_index = int(task_doc.get("pr_index") or payload.get("pr_index") or 0)
    pr_kind = str(task_doc.get("pr_kind") or payload.get("pr_kind") or "bug-fix")
    cargo_test_args = (
        [str(x) for x in task_doc["cargo_test_args"]]
        if isinstance(task_doc.get("cargo_test_args"), list)
        else []
    )
    skip_fplint_check = bool(task_doc.get("skip_fplint_check", False))
    hidden_oracle_patch = str(
        oracle_doc.get("hidden_oracle_patch") or payload.get("hidden_oracle_patch") or ""
    )
    hidden_oracle_files = (
        oracle_doc.get("hidden_oracle_files")
        if isinstance(oracle_doc.get("hidden_oracle_files"), dict)
        else (
            payload.get("hidden_oracle_files")
            if isinstance(payload.get("hidden_oracle_files"), dict)
            else {}
        )
    )
    hidden_oracle_appends = (
        oracle_doc.get("hidden_oracle_appends")
        if isinstance(oracle_doc.get("hidden_oracle_appends"), dict)
        else (
            payload.get("hidden_oracle_appends")
            if isinstance(payload.get("hidden_oracle_appends"), dict)
            else {}
        )
    )

    arm_b_meta = payload.get("arm_b") if isinstance(payload.get("arm_b"), dict) else {}
    arm_c_meta = payload.get("arm_c") if isinstance(payload.get("arm_c"), dict) else {}
    no_clippy = has_embedded_base or os.environ.get("FPLINT_NO_CLIPPY") == "1"

    row_b = grade_arm(
        base_repo,
        base_files,
        repo_tar_gz_b64,
        base_sha,
        "B",
        resolve_diff_path(arm_b_arg, "arm_b"),
        arm_b_meta,
        pr_kind,
        chain_id,
        pr_index,
        hidden_oracle_patch,
        hidden_oracle_files,
        hidden_oracle_appends,
        cargo_test_args,
        skip_fplint_check,
        fplint_bin,
        no_clippy,
    )
    row_c = grade_arm(
        base_repo,
        base_files,
        repo_tar_gz_b64,
        base_sha,
        "C",
        resolve_diff_path(arm_c_arg, "arm_c"),
        arm_c_meta,
        pr_kind,
        chain_id,
        pr_index,
        hidden_oracle_patch,
        hidden_oracle_files,
        hidden_oracle_appends,
        cargo_test_args,
        skip_fplint_check,
        fplint_bin,
        no_clippy,
    )

    out_dir = Path("out")
    out_dir.mkdir(parents=True, exist_ok=True)
    summary = {
        "chain_id": chain_id,
        "pr_index": pr_index,
        "pr_kind": pr_kind,
        "base_sha": row_b["base_sha"] or row_c["base_sha"] or base_sha,
        "arm_b": row_b,
        "arm_c": row_c,
        "arm_c_strictly_better": row_b["defective_handoff"] and not row_c["defective_handoff"],
        "arm_b_strictly_better": row_c["defective_handoff"] and not row_b["defective_handoff"],
    }
    (out_dir / "adjudication.json").write_text(
        json.dumps(summary, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    (out_dir / "report.json").write_text(
        json.dumps({"result": summary}, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    (out_dir / "results.jsonl").write_text(
        json.dumps(row_b, ensure_ascii=False) + "\n" + json.dumps(row_c, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    print(json.dumps({"result": summary}, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
