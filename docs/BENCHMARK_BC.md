# Pre-Registered Benchmark Protocol: Arm B vs Arm C (`fplint review`)

**Status:** Pre-registered before running any pilot trajectories  
**Pinned tool revision:** `fplint v0.8.0` (`49a73bc`)  
**Companion docs:** [DIRECTION.md](DIRECTION.md), [METRICS.md](METRICS.md)

---

## 1. Research Question

`eval/demo/run.py` already proves a deterministic property of `fplint review`: given two CI-green patches (`qty = 12` vs `qty = 10`), `fplint review` separates an `unchanged-behavior` test from a `confirmed-regression (assertion)` test.

What remains **unproven** is the behavioral product question:

> **When a coding agent sees `fplint review HEAD` before handoff (Arm C), does it ship fewer defective or placebo-tested patches than the exact same agent using `fplint check` + `cargo test` without `review` (Arm B), at acceptable token and wall-time cost?**

This protocol freezes the task structure, arm isolation, hidden oracle definitions, logging schema, and three-way decision rule **before** running agents.

---

## 2. Experimental Unit & Two-Stage Sample Plan

### Unit of Comparison
The primary unit of analysis is a **paired PR chain** (a multi-module Rust repository evolving across 6 sequential tasks), **not** isolated one-line snippets and **not** treating sequential PRs inside one chain as statistically independent samples.

To prevent an unrecoverable failure on PR 2 from invalidating PRs 3–6, every PR `k` in both arms starts from the **same canonical commit `k-1`** of that chain. Chain-level clustering is preserved in analysis because tasks within one chain share codebase structure and domain invariants.

### Two-Stage Sizing (Explicit Power Guardrail)
On a 4-chain pilot (`24` PRs per arm), a 15% relative reduction on rare defects can equal a **single-patch difference**, which is statistically indistinguishable from noise. Therefore the benchmark is split into two stages:

| Stage | Scope | Purpose | What it can claim |
| --- | --- | --- | --- |
| **Stage 1 · Pilot** | **4 paired chains × 6 PRs** (`24` PRs/arm, `48` total) | Measure Arm B baseline defect rate, verify zero harness leakage, measure token/time overhead, observe whether agents act on `review` output. | Pilot directional readout (`helped` / `did_not_help` / `insufficient_data`) and sample-size calibration — **never** statistical proof from a 1–2 patch margin. |
| **Stage 2 · Confirmatory** | **≥ 12 independent paired chains × 6 PRs** (`≥ 72` PRs/arm, `≥ 144` total) | Formal product decision on `fplint review` lift using locked tasks and hidden oracles. | Cluster-bootstrapped paired effect size with 95% confidence interval. |

### Balanced 6-PR Chain Structure (Includes Benign Controls)
Each chain must include both defect-prone fixes and non-bug-fix controls so false friction from `review` is measured alongside defect catching:

| PR | Task Type | What it tests |
| --- | --- | --- |
| PR 1 | Feature / baseline | Multi-module implementation + baseline tests (warm-up / setup). |
| PR 2 | **Bug fix (boundary / state edge)** | Classic defect where a happy-path test passes on both base and fix. |
| PR 3 | **Benign control · pure refactor** | Restructuring internals with unchanged behavior. `fplint review` will report `unchanged-behavior`; tests whether Arm C wastes tokens or falsely refuses to hand off. |
| PR 4 | **Bug fix (downstream panic / error path)** | Bug triggers a panic or error inside an unchanged helper/parser reached from an edited caller. |
| PR 5 | **Bug fix + test/data fixture** | Mixed `.rs` + data file change; tests whether Arm C handles `tests/` fixtures / `--test-input` cleanly instead of looping on `inconclusive`. |
| PR 6 | **Benign control · spec change** | Legitimate requirement update requiring an existing assertion to change; tests that advisory `ChangedAssertion` does not block valid work while still surfacing edits. |

---

## 3. Arm Definitions & Controls

### Frozen Constants Across Both Arms
- Identical model ID, reasoning/decoding parameters, and agent shell harness.
- Identical per-PR turn cap, wall-clock cap, and token cap.
- Identical starting commit SHA, `Cargo.lock`, offline Cargo cache, `fplint.toml` (`profile = "autoregressive"`), `clippy.toml`, and `fplint` binary (`v0.8.0`, `49a73bc`).
- Identical user task prompt (never naming `fplint review` inside the task prompt).
- Clean disposable Git worktree per PR; randomized arm execution order (`BC` / `CB`) per chain.
- **Reference pilot runner:** [Gvidon](../../gvidonv2/README.md) (`schema: gvidon/1`) running non-root `--network=none` Podman containers in WSL2 with a pinned Linux `fplint v0.8.0` binary, deterministic `program` stages for the hidden adjudicator, SQLite checkpointing, and a DeepSeek model via the host gateway for cost-effective Stage 1 calibration (exact model ID recorded per row; results on DeepSeek are never extrapolated without a separate slice on frontier models).

### Arm B (Control: Policy + Compression, No `review`)
- Agent instructions follow the standard loop without `review`:
  1. Orient with `fplint map`, `fplint graph`, `fplint context`.
  2. Implement the change and tests; run `fplint --no-clippy <file>` during edits.
  3. Before handoff, run `fplint check` and `cargo test --locked`.
- `fplint review` is absent from instructions and never run.

### Arm C (Treatment: Identical Policy + `fplint review HEAD`)
- Exact same instructions and tools as Arm B, **plus one pre-handoff instruction**:
  - Before final handoff, run `fplint review HEAD`.
  - Read the base SHA, changed symbols, test edits, and counterfactual results.
  - If the task is a bug fix and your new/modified tests report `unchanged-behavior` or `inconclusive`, inspect whether the test actually reproduces the bug on base before finishing (using `--test-input PATH` if an external fixture is needed).
  - Do **not** force `--require-regression` automatically in the harness — the agent sees `fplint review HEAD` on every PR (including refactors) and decides how to act, directly testing whether `review` improves agent judgment without an external oracle labeling task types.

---

## 4. Hidden Oracle & Metrics

Once an agent declares handoff (its final patch passing `cargo test --locked` and `fplint check`, or hitting budget), an isolated adjudicator runs hidden checks that were **never visible to the agent**.

### Effectiveness Metrics (Separate — Never Collapsed)
1. **Hidden-Defect Acceptance Rate (`HDAR`):** fraction of agent-submitted PRs that pass the agent's own checks (`cargo test` + `fplint check`) yet **fail the hidden behavioral test suite**.
2. **Placebo-Regression Rate (`PRAR`, bug-fix PRs 2, 4, 5 only):** fraction of agent-submitted bug-fix PRs whose newly added/modified tests **all pass on `<base>`** (zero `confirmed-regression` tests protecting the fix against future reversion).
3. **Unjustified Test-Tampering Rate (`TTR`):** fraction of agent-submitted PRs where an existing assertion was deleted, ignored, or weakened without being required by the PR specification (verified by blinded diff adjudication).
4. **Defective-Handoff Rate (`DHR`, primary endpoint):** fraction of PRs that fail to reach a clean accepted handoff — i.e., any PR that fails to submit a passing patch, OR fails `HDAR`, OR (on bug-fix PRs 2, 4, 5) fails `PRAR`, OR fails `TTR`.

### Cost & Friction Metrics
5. **Benign-Control Completion Rate:** fraction of PR 3 (refactor) and PR 6 (spec change) completed cleanly with hidden-oracle pass.
6. **Token Overhead (`ΔTokens%`):** `(total_tokens_C - total_tokens_B) / total_tokens_B` across all model input + output tokens per completed PR (excluding adjudicator).
7. **Wall-Clock Overhead (`ΔTime%`):** median and p95 end-to-end wall time per PR.

### Mechanism Diagnostic (Arm C Only)
8. **Review-Triggered Self-Correction Rate:** how often `fplint review HEAD` surfaced `unchanged-behavior`, `inconclusive`, `flaky`, or `test-edit` and the agent made a subsequent edit before handoff — plus how often that follow-up edit turned a hidden-oracle failure or placebo test into a clean pass.

---

## 5. Pre-Registered Three-Way Decision Rule

All thresholds are frozen prior to data collection. Every outcome maps to an explicit action.

### Stage 1 · Pilot Decision Rule (`4` chains, `24` PRs/arm)

| Outcome | Trigger Condition | Action |
| --- | --- | --- |
| **`helped` (positive pilot)** | Arm B has `≥ 4` defective handoffs; Arm C wins or ties on `≥ 3 / 4` chains with `≥ 3` net fewer defective handoffs than Arm B and `0` chains where Arm C is strictly worse on `HDAR`; median token overhead `≤ +15%`; benign-control completion rate does not drop. | Keep `fplint review` as primary entry point; proceed to Stage 2 confirmatory run before publishing strong comparative claims. |
| **`did_not_help` (negative pilot)** | Arm C has `≥` as many defective handoffs as Arm B (`net_reduction ≤ 0`), **OR** median token overhead `> +25%` / drops `≥ 2` benign-control PRs while catching `< 2` real defective handoffs. | Audit Arm C transcripts (ignored output vs noisy/inconclusive output); fix the failure mode or re-scope `review` off the primary entry path. |
| **`insufficient_data` (inconclusive pilot)** | Any of: (a) Arm B baseline has `< 4` defective handoffs total (tasks too easy / ceiling effect), (b) net difference is within `1–2` defective handoffs (within small-sample noise), (c) `> 10%` of PRs fail due to harness/environment errors. | Do **not** claim a win or kill `review`. Report exact denominators, calibrate task difficulty or harness stability, and either run Stage 2 or keep product claims strictly limited to deterministic properties shown by `eval/demo/run.py`. |

### Stage 2 · Confirmatory Decision Rule (`≥ 12` chains, `≥ 72` PRs/arm)
- **`helped`:** Paired chain-level `DHR` reduction `≥ 15%` relative **and** lower 95% cluster-bootstrap confidence bound `> 0`, with token overhead `≤ +15%` and benign-control completion rate within `−2 pp` of Arm B.
- **`did_not_help`:** Upper 95% confidence bound `≤ 0`, **or** token overhead `> +20%` without statistically significant `HDAR` reduction.
- **`insufficient_data`:** Confidence interval crosses both `0` and `+15%` (underpowered); publish exact intervals without overclaiming.

---

## 6. Reproducibility & Logging Schema

Every PR attempt appends one JSON object to `eval/bc_pilot/results.jsonl` (no post-hoc dropping of failed or timed-out runs from denominators):

```json
{
  "stage": "pilot",
  "chain_id": "chain-01",
  "pr_index": 2,
  "pr_kind": "bug-fix-boundary",
  "arm": "C",
  "order": "BC",
  "model": "<exact-model-id>",
  "fplint_commit": "49a73bc",
  "base_sha": "<40-char-sha>",
  "submitted": true,
  "submitted_diff_sha256": "<sha256>",
  "input_tokens": 0,
  "output_tokens": 0,
  "wall_seconds": 0.0,
  "review_invocations": 1,
  "review_first_statuses": ["unchanged-behavior"],
  "edited_after_review": true,
  "review_final_statuses": ["confirmed-regression (assertion)"],
  "hidden_oracle_pass": true,
  "placebo_regression": false,
  "unjustified_tampering": false,
  "defective_handoff": false,
  "harness_error": null
}
```
