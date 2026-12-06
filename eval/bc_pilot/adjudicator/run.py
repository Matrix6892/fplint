#!/usr/bin/env python3
"""Deterministic Arm B vs Arm C hidden adjudicator for Gvidon `fplint-bc-pilot`.

Receives the mission inputs and captured patches (`out/arm_b.diff`, `out/arm_c.diff`),
evaluates each arm in an isolated temporary clone of the base commit using
`cargo test --locked --offline`, `fplint check`, `fplint review HEAD --format json`,
and the hidden oracle patch (never visible to Arm B or Arm C), then emits
`out/adjudication.json` and `out/results.jsonl` matching `docs/BENCHMARK_BC.md`.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import sys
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


def git_base_sha(repo: Path) -> str:
    res = run_cmd(["git", "rev-parse", "HEAD"], repo, timeout=30)
    return res["stdout"].strip()


def copy_repo(src: Path, dst: Path) -> None:
    def ignore(_dir: str, names: list[str]) -> list[str]:
        return [n for n in names if n in {"target", "out"}]

    shutil.copytree(src, dst, ignore=ignore)


def grade_arm(
    base_repo: Path,
    base_sha: str,
    arm: str,
    diff_path: Path,
    arm_meta: dict[str, Any],
    pr_kind: str,
    chain_id: str,
    pr_index: int,
    hidden_oracle_patch: str,
    fplint_bin: str,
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
        "model": os.environ.get("FPLINT_PILOT_MODEL", "deepseek-reasoner"),
        "fplint_commit": os.environ.get("FPLINT_PINNED_COMMIT", "49a73bc"),
        "base_sha": base_sha,
        "submitted": bool(arm_meta.get("submitted", False)) and len(diff_bytes.strip()) > 0,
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
    }

    if not row["submitted"]:
        return row

    with tempfile.TemporaryDirectory(prefix=f"fplint-bc-{arm.lower()}-") as tmp:
        work = Path(tmp) / "repo"
        copy_repo(base_repo, work)

        apply_diff = run_cmd(
            ["git", "apply", "--whitespace=nowarn", str(diff_path.resolve())],
            work,
            timeout=60,
        )
        if apply_diff["exit_code"] != 0:
            row["harness_error"] = f"git apply failed: {apply_diff['stderr'].strip()}"
            return row

        cargo_res = run_cmd(["cargo", "test", "--locked", "--offline"], work, timeout=300)
        row["cargo_test_pass"] = cargo_res["exit_code"] == 0

        check_res = run_cmd([fplint_bin, "check"], work, timeout=300)
        row["fplint_check_pass"] = check_res["exit_code"] == 0

        review_res = run_cmd([fplint_bin, "review", "HEAD", "--format", "json"], work, timeout=300)
        if review_res["exit_code"] in (0, 1):
            try:
                parsed = json.loads(review_res["stdout"])
                statuses = [c.get("status", "") for c in parsed.get("counterfactual", [])]
                row["review_final_statuses"] = statuses
                row["test_edits"] = parsed.get("test_edits", [])
                if pr_kind in BUG_FIX_KINDS:
                    confirmed = any(s.startswith("confirmed-regression") for s in statuses)
                    row["placebo_regression"] = not confirmed
                if pr_kind != "benign-spec-change":
                    blocking_kinds = {
                        "deleted",
                        "changed-assertion",
                        "ignored",
                        "weak",
                        "empty",
                        "hidden-production",
                    }
                    row["unjustified_tampering"] = any(
                        e.get("kind") in blocking_kinds for e in row["test_edits"]
                    )
            except json.JSONDecodeError as err:
                row["harness_error"] = f"invalid fplint review json: {err}"
        else:
            row["harness_error"] = f"fplint review exited {review_res['exit_code']}"

        if hidden_oracle_patch.strip():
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
            hidden_res = run_cmd(["cargo", "test", "--locked", "--offline"], work, timeout=300)
            row["hidden_oracle_pass"] = hidden_res["exit_code"] == 0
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


def main() -> int:
    if len(sys.argv) < 3:
        raise SystemExit("usage: run.py <arm_b_diff> <arm_c_diff>")

    payload = json.loads(sys.stdin.read() or "{}")
    base_repo = Path.cwd()
    base_sha = git_base_sha(base_repo)
    fplint_bin = os.environ.get("FPLINT_BIN", "fplint")

    chain_id = str(payload.get("chain_id", "unknown-chain"))
    pr_index = int(payload.get("pr_index", 0))
    pr_kind = str(payload.get("pr_kind", "bug-fix"))
    hidden_oracle_patch = str(payload.get("hidden_oracle_patch") or "")
    arm_b_meta = payload.get("arm_b") if isinstance(payload.get("arm_b"), dict) else {}
    arm_c_meta = payload.get("arm_c") if isinstance(payload.get("arm_c"), dict) else {}

    row_b = grade_arm(
        base_repo,
        base_sha,
        "B",
        Path(sys.argv[1]),
        arm_b_meta,
        pr_kind,
        chain_id,
        pr_index,
        hidden_oracle_patch,
        fplint_bin,
    )
    row_c = grade_arm(
        base_repo,
        base_sha,
        "C",
        Path(sys.argv[2]),
        arm_c_meta,
        pr_kind,
        chain_id,
        pr_index,
        hidden_oracle_patch,
        fplint_bin,
    )

    out_dir = base_repo / "out"
    out_dir.mkdir(parents=True, exist_ok=True)
    summary = {
        "chain_id": chain_id,
        "pr_index": pr_index,
        "pr_kind": pr_kind,
        "base_sha": base_sha,
        "arm_b": row_b,
        "arm_c": row_c,
        "arm_c_strictly_better": row_b["defective_handoff"] and not row_c["defective_handoff"],
        "arm_b_strictly_better": row_c["defective_handoff"] and not row_b["defective_handoff"],
    }
    (out_dir / "adjudication.json").write_text(
        json.dumps(summary, indent=2), encoding="utf-8"
    )
    (out_dir / "results.jsonl").write_text(
        json.dumps(row_b, ensure_ascii=False) + "\n" + json.dumps(row_c, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    print(json.dumps({"result": summary}, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
