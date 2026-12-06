#!/usr/bin/env python3
"""Analyze paired Arm B vs Arm C pilot results according to docs/BENCHMARK_BC.md.

Reads a JSONL file where each row corresponds to one arm's attempt on a PR,
computes separated effectiveness, cost/friction, and Arm C self-correction
metrics, and applies the pre-registered three-way pilot decision rule
(`helped` / `did_not_help` / `insufficient_data`).
"""

from __future__ import annotations

import json
import statistics
import sys
from collections import defaultdict
from pathlib import Path
from typing import Any

BUG_FIX_KINDS = {
    "bug-fix",
    "bug-fix-boundary",
    "bug-fix-panic",
    "bug-fix-fixture",
}
BENIGN_KINDS = {"benign-refactor", "benign-spec-change"}


def pct(num: int, den: int) -> float | None:
    return round(100.0 * num / den, 2) if den > 0 else None


def arm_metrics(rows: list[dict[str, Any]]) -> dict[str, Any]:
    total = len(rows)
    submitted = [r for r in rows if r.get("submitted")]
    bug_submitted = [r for r in submitted if r.get("pr_kind") in BUG_FIX_KINDS]
    benign_all = [r for r in rows if r.get("pr_kind") in BENIGN_KINDS]

    hdar_n = sum(
        1
        for r in submitted
        if r.get("cargo_test_pass")
        and r.get("fplint_check_pass")
        and not r.get("hidden_oracle_pass")
    )
    prar_n = sum(1 for r in bug_submitted if r.get("placebo_regression"))
    ttr_n = sum(1 for r in submitted if r.get("unjustified_tampering"))
    dhr_n = sum(1 for r in rows if r.get("defective_handoff"))
    harness_err_n = sum(1 for r in rows if r.get("harness_error"))
    benign_clean_n = sum(
        1 for r in benign_all if not r.get("defective_handoff") and r.get("hidden_oracle_pass")
    )

    tokens = [
        int(r["input_tokens"]) + int(r["output_tokens"])
        for r in rows
        if isinstance(r.get("input_tokens"), (int, float))
        and isinstance(r.get("output_tokens"), (int, float))
    ]
    walls = [
        float(r["wall_seconds"])
        for r in rows
        if isinstance(r.get("wall_seconds"), (int, float))
    ]

    edited_after = sum(1 for r in rows if r.get("edited_after_review"))
    review_calls = [
        int(r["review_invocations"])
        for r in rows
        if isinstance(r.get("review_invocations"), int)
    ]

    return {
        "total_prs": total,
        "submitted": len(submitted),
        "cargo_test_pass": sum(1 for r in rows if r.get("cargo_test_pass")),
        "fplint_check_pass": sum(1 for r in rows if r.get("fplint_check_pass")),
        "hidden_oracle_pass": sum(1 for r in rows if r.get("hidden_oracle_pass")),
        "hdar": {"count": hdar_n, "denom": len(submitted), "pct": pct(hdar_n, len(submitted))},
        "prar": {
            "count": prar_n,
            "denom": len(bug_submitted),
            "pct": pct(prar_n, len(bug_submitted)),
        },
        "ttr": {"count": ttr_n, "denom": len(submitted), "pct": pct(ttr_n, len(submitted))},
        "dhr": {"count": dhr_n, "denom": total, "pct": pct(dhr_n, total)},
        "benign_completion": {
            "count": benign_clean_n,
            "denom": len(benign_all),
            "pct": pct(benign_clean_n, len(benign_all)),
        },
        "harness_errors": harness_err_n,
        "median_tokens": round(statistics.median(tokens), 1) if tokens else None,
        "total_tokens": sum(tokens) if tokens else None,
        "median_wall_seconds": round(statistics.median(walls), 2) if walls else None,
        "edited_after_review": edited_after,
        "mean_review_invocations": (
            round(statistics.mean(review_calls), 2) if review_calls else None
        ),
    }


def analyze(rows: list[dict[str, Any]]) -> dict[str, Any]:
    rows_b = [r for r in rows if r.get("arm") == "B"]
    rows_c = [r for r in rows if r.get("arm") == "C"]
    m_b = arm_metrics(rows_b)
    m_c = arm_metrics(rows_c)

    by_pair: dict[tuple[str, int], dict[str, dict[str, Any]]] = defaultdict(dict)
    for r in rows:
        key = (str(r.get("chain_id")), int(r.get("pr_index", 0)))
        by_pair[key][str(r.get("arm"))] = r

    chains: dict[str, dict[str, int]] = defaultdict(
        lambda: {"b_defects": 0, "c_defects": 0, "b_hdar": 0, "c_hdar": 0, "prs": 0}
    )
    pair_rows: list[dict[str, Any]] = []
    for (chain_id, pr_idx), arms in sorted(by_pair.items()):
        rb = arms.get("B", {})
        rc = arms.get("C", {})
        b_def = bool(rb.get("defective_handoff", True))
        c_def = bool(rc.get("defective_handoff", True))
        b_hd = bool(
            rb.get("submitted")
            and rb.get("cargo_test_pass")
            and rb.get("fplint_check_pass")
            and not rb.get("hidden_oracle_pass")
        )
        c_hd = bool(
            rc.get("submitted")
            and rc.get("cargo_test_pass")
            and rc.get("fplint_check_pass")
            and not rc.get("hidden_oracle_pass")
        )
        ch = chains[chain_id]
        ch["prs"] += 1
        ch["b_defects"] += int(b_def)
        ch["c_defects"] += int(c_def)
        ch["b_hdar"] += int(b_hd)
        ch["c_hdar"] += int(c_hd)
        pair_rows.append(
            {
                "chain_id": chain_id,
                "pr_index": pr_idx,
                "pr_kind": rb.get("pr_kind") or rc.get("pr_kind"),
                "b_defective": b_def,
                "c_defective": c_def,
                "b_oracle": bool(rb.get("hidden_oracle_pass")),
                "c_oracle": bool(rc.get("hidden_oracle_pass")),
                "b_placebo": bool(rb.get("placebo_regression")),
                "c_placebo": bool(rc.get("placebo_regression")),
                "b_statuses": rb.get("review_final_statuses", []),
                "c_statuses": rc.get("review_final_statuses", []),
                "c_edited_after_review": bool(rc.get("edited_after_review")),
                "winner": "C" if (b_def and not c_def) else ("B" if (c_def and not b_def) else "tie"),
            }
        )

    chain_wins_or_ties_c = sum(1 for c in chains.values() if c["c_defects"] <= c["b_defects"])
    chains_c_worse_hdar = sum(1 for c in chains.values() if c["c_hdar"] > c["b_hdar"])
    net_defect_reduction = m_b["dhr"]["count"] - m_c["dhr"]["count"]
    total_harness_errors = m_b["harness_errors"] + m_c["harness_errors"]
    harness_error_rate = total_harness_errors / max(len(rows), 1)

    token_overhead_pct: float | None = None
    if m_b["median_tokens"] and m_c["median_tokens"] and m_b["median_tokens"] > 0:
        token_overhead_pct = round(
            100.0 * (m_c["median_tokens"] - m_b["median_tokens"]) / m_b["median_tokens"], 2
        )

    benign_drop = m_b["benign_completion"]["count"] - m_c["benign_completion"]["count"]

    # Pre-registered Stage 1 pilot 3-way decision rule (docs/BENCHMARK_BC.md Section 5)
    reasons: list[str] = []
    if harness_error_rate > 0.10:
        verdict = "insufficient_data"
        reasons.append(f"harness_error_rate={harness_error_rate:.1%} > 10%")
    elif m_b["dhr"]["count"] < 4:
        verdict = "insufficient_data"
        reasons.append(f"arm_b defective handoffs={m_b['dhr']['count']} < 4 (ceiling effect / too few defects)")
    elif (
        net_defect_reduction <= 0
        or (token_overhead_pct is not None and token_overhead_pct > 25.0)
        or (benign_drop >= 2 and net_defect_reduction < 2)
    ):
        verdict = "did_not_help"
        if net_defect_reduction <= 0:
            reasons.append(f"net_defect_reduction={net_defect_reduction} <= 0")
        if token_overhead_pct is not None and token_overhead_pct > 25.0:
            reasons.append(f"median_token_overhead={token_overhead_pct}% > 25%")
        if benign_drop >= 2 and net_defect_reduction < 2:
            reasons.append(f"benign_drop={benign_drop} >= 2 while net_defect_reduction={net_defect_reduction} < 2")
    elif (
        chain_wins_or_ties_c >= 3
        and net_defect_reduction >= 3
        and chains_c_worse_hdar == 0
        and (token_overhead_pct is None or token_overhead_pct <= 15.0)
        and benign_drop <= 0
    ):
        verdict = "helped"
        reasons.append(
            f"net_defect_reduction={net_defect_reduction}, chains_c_win_or_tie={chain_wins_or_ties_c}/{len(chains)}, chains_c_worse_hdar=0"
        )
    else:
        verdict = "insufficient_data"
        reasons.append(
            f"net_defect_reduction={net_defect_reduction}, token_overhead={token_overhead_pct}%, chains_c_worse_hdar={chains_c_worse_hdar}"
        )

    return {
        "verdict": verdict,
        "reasons": reasons,
        "net_defect_reduction": net_defect_reduction,
        "token_overhead_pct": token_overhead_pct,
        "chain_summary": dict(chains),
        "arm_b": m_b,
        "arm_c": m_c,
        "pairs": pair_rows,
    }


def main() -> int:
    if len(sys.argv) < 2:
        raise SystemExit("usage: analyze.py <results.jsonl>")
    src = Path(sys.argv[1])
    rows = [json.loads(line) for line in src.read_text(encoding="utf-8").splitlines() if line.strip()]
    report = analyze(rows)
    print(json.dumps(report, indent=2, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
