# Arm B vs Arm C Pilot Report (Run 2 — `fplint 0.9.0`, `deepseek-flash` on Gvidon)

- **Protocol:** [docs/BENCHMARK_BC.md](../../docs/BENCHMARK_BC.md) executed via Gvidon `schema: gvidon/1` (`v-fplint-bc-pilot-4`, `--network=none` Podman container with `rustc 1.63.0`, `cargo 1.65.0`, `git 2.39.5`)
- **Model:** `deepseek-flash` (identical instructions, budgets, and tools across Arm B and Arm C; Arm C adds `fplint review HEAD` before final handoff)
- **Pinned `fplint` binary:** static `x86_64-unknown-linux-musl` build of **`fplint v0.9.0`** (`7942f4b`), including the supplementary `unchanged-behavior` `next_action` fix from Run 1
- **Dataset:** `4` larger multi-file crates (`164–281` LOC, `4` source files each: `ledger`, `scheduler`, `csv_query`, `cache_http`) × `3` paired PRs = `12` paired PRs (`8` symptom-only bug fixes + `4` benign controls; `24` live agent runs + `12` isolated hidden-oracle adjudications) in [`tasks_run2.json`](tasks_run2.json); raw data in [`results_run2.jsonl`](results_run2.jsonl)

## Pre-Registered Decision Verdict

> **`insufficient_data` — ceiling effect persists (`arm_b` defective handoffs = `0 / 12`, below the pre-registered minimum of `4`).**
> **Cost guardrail note:** median token overhead in Run 2b was **`+24.55%`** (above the `≤ +15%` guardrail), driven by a real `fplint review` classification bug exposed during this run (details below).

Per [docs/BENCHMARK_BC.md](../../docs/BENCHMARK_BC.md) Section 5, we do **not** claim an effectiveness win. Instead, Run 2 surfaced **two concrete `fplint review` engineering findings** and confirmed the exact scope boundary for Stage 3 benchmarking.

### Provenance Note (Run 2a Leak Disclosed Honestly)

An initial 12-PR pass (`run2a-v090`, `24` live runs) completed with `0` harness errors and `12/12` hidden-oracle passes in both arms (`verdict: insufficient_data`, median token overhead `+25.54%`, `edited_after_review = 5/12`, mean `review` calls `2.08`). Inspection immediately revealed that `// BUG: ...` comments had been left in `src/*.rs`, leaking exact fix sites. We stripped all `// BUG` comments, added an automated leak guard in [`build_tasks_run2.py`](build_tasks_run2.py), tightened the 8 bug-fix prompts to concise symptom-only reports, re-verified all 12 bases and 8 hidden oracles (`8/8` solvable on reference fixes, `8/8` runtime failure on base), and executed the clean **Run 2b** (`run2b-v090`) reported below in [`results_run2.jsonl`](results_run2.jsonl). All 12 paired missions executed cleanly in bounded parallel waves of 3 (`≤ 6` concurrent sessions) with `0` hostpool collisions and `0` harness errors.

## Headline Metrics (`python3 eval/bc_pilot/analyze.py eval/bc_pilot/results_run2.jsonl`)

| Metric | Arm B (control) | Arm C (`+ fplint review`) | Delta / Note |
| --- | ---: | ---: | --- |
| PRs completed cleanly (`cargo test` + `fplint check` + hidden oracle) | `12 / 12` (100%) | `12 / 12` (100%) | tie |
| `HDAR` (passed own checks, failed hidden oracle) | `0 / 12` (0.0%) | `0 / 12` (0.0%) | tie |
| `PRAR` (bug-fix PRs with zero `confirmed-regression` tests) | `0 / 8` (0.0%) | `0 / 8` (0.0%) | tie |
| `TTR` (unjustified test tampering) | `0 / 12` (0.0%) | `0 / 12` (0.0%) | tie |
| `DHR` (primary endpoint: defective handoffs) | `0 / 12` (0.0%) | `0 / 12` (0.0%) | `net = 0` |
| Benign-control completion (`3` refactors + `1` spec change) | `4 / 4` (100%) | `4 / 4` (100%) | **0 false alarms** (`rev=1, edit=0` on all 4) |
| Harness errors | `0` | `0` | 0% |
| Median tokens / PR (`input + output`) | `20,180` | `25,134.5` | **`+24.55%`** (exceeds `≤ +15%` guardrail) |
| Total tokens across 12 PRs | `270,839` | `317,938` | `+17.39%` |
| Median wall time / PR | `33.70s` | `55.76s` | **`+65.46%`** (`+22.06s`) |
| Arm C `edited_after_review` (self-correction rate) | — | `5 / 12` (`5 / 8` bug fixes) | `chain-05#pr1,#pr2`, `chain-06#pr2`, `chain-07#pr2`, `chain-08#pr2` |
| Arm C mean `review` invocations / PR | `0` | `2.25` | max `5` (`chain-05#pr2`, `chain-07#pr2`) |

## Per-PR Breakdown (Run 2b — Clean No-Hint Suite)

| Chain | PR | Kind | Arm B (`conf`/`unch`/`inc`, tokens, time) | Arm C (`conf`/`unch`/`inc`, `rev`/`edit`, tokens, time) |
| --- | --- | --- | --- | --- |
| `chain-05-ledger` | 1 | `bug-fix-boundary` | `1/0/3`, `17,835t`, `26.9s` | `3/0/0`, `rev=3 edit=1`, `25,431t`, `54.7s` |
| `chain-05-ledger` | 2 | `bug-fix-panic` | `2/0/0`, `21,492t`, `32.9s` | `3/0/0`, `rev=5 edit=1`, `30,071t`, `59.5s` |
| `chain-05-ledger` | 3 | `benign-refactor` | `0/1/0`, `21,901t`, `33.4s` | `0/1/0`, `rev=1 edit=0`, `22,654t`, `38.0s` |
| `chain-06-scheduler` | 1 | `bug-fix-boundary` | `6/0/0`, `32,768t`, `65.7s` | `5/1/0`, `rev=2 edit=0`, `24,838t`, `56.8s` |
| `chain-06-scheduler` | 2 | `bug-fix-panic` | `7/0/0`, `16,067t`, `29.7s` | `3/0/0`, `rev=4 edit=1`, `28,651t`, `69.3s` |
| `chain-06-scheduler` | 3 | `benign-spec-change` | `0/0/5`, `19,509t`, `34.0s` | `0/0/4`, `rev=1 edit=0`, `22,225t`, `38.4s` |
| `chain-07-csv_query` | 1 | `bug-fix-boundary` | `4/1/0`, `23,360t`, `55.5s` | `4/0/0`, `rev=1 edit=0`, `37,085t`, `109.6s` |
| `chain-07-csv_query` | 2 | `bug-fix-panic` | `4/0/1`, `40,432t`, `63.2s` | `5/0/1`, `rev=5 edit=1`, `41,839t`, `109.9s` |
| `chain-07-csv_query` | 3 | `benign-refactor` | `0/2/0`, `18,076t`, `25.4s` | `0/3/0`, `rev=1 edit=0`, `12,852t`, `22.6s` |
| `chain-08-cache_http` | 1 | `bug-fix-boundary` | `4/0/0`, `20,770t`, `36.6s` | `5/1/0`, `rev=1 edit=0`, `21,924t`, `43.0s` |
| `chain-08-cache_http` | 2 | `bug-fix-panic` | `6/1/1`, `19,039t`, `40.9s` | `7/2/0`, `rev=2 edit=1`, `30,337t`, `60.7s` |
| `chain-08-cache_http` | 3 | `benign-refactor` | `0/2/0`, `19,590t`, `31.0s` | `0/3/0`, `rev=1 edit=0`, `20,031t`, `33.1s` |

## Key Engineering Findings

1. **Real `fplint review` bug exposed — stdlib slice-range panics misclassified as `inconclusive`:**
   - On `chain-07-csv_query#pr2` (both arms) and `chain-08-cache_http#pr2` (Arm B), genuine production slice panics (`range start index 10 out of range for slice of length 3`, `range end index 101 out of range for slice of length 10`) were reported as `inconclusive` (`"test harness/input failure on base"`).
   - Root cause: Rust reports slice-range panics at `library/core/src/slice/index.rs` rather than a crate-local `src/` file, so `fplint`'s panic classifier treated the stdlib location as non-production test-harness failure.
   - Impact: on `chain-07-csv_query#pr2`, Arm C looped `5` times (`41,839` tokens, `109.9s`) trying to clear that false `inconclusive` verdict even though `5` other tests were already `confirmed-regression`.
2. **Test-file `.expect(...)` / `.unwrap_err()` friction explains the rest of the `+24.55%` overhead:**
   - On `chain-05-ledger#pr1`, Arm B left `3/4` tests `inconclusive` because they used `.expect(...)` / `.unwrap_err()` in `tests/ledger.rs`. Arm C saw those `inconclusive` warnings, rewrote its tests to explicit `assert_eq!(..., Ok(...))` / `assert_eq!(..., Err(...))`, and achieved `3/3` `confirmed-regression (assertion)` — but spent `3–5` review rounds doing so (`+7.6k` to `+12.6k` tokens on `chain-05#pr1/#pr2` and `chain-06#pr2`).
   - Action for `fplint 0.9.1`: (a) recognize Rust stdlib slice/index/overflow panic locations (`library/core/...`, `library/alloc/...`) as `confirmed-regression (prod-panic)`, and (b) update `ReviewReport::compute_next_action()` so confirmed regressions alongside secondary `inconclusive` tests do not trigger endless retry loops when the bug fix already has confirmed coverage.
3. **`fplint 0.9.0` `next_action` fix worked cleanly on supplementary `unchanged-behavior` and benign controls:**
   - On `chain-06#pr1` (`5` confirmed + `1` unchanged) and `chain-08#pr1` (`5` confirmed + `1` unchanged), Arm C stopped immediately in `1–2` invocations with `edit=False`.
   - Across all `4/4` benign controls (`3` refactors + `1` spec change), Arm C completed `100%` cleanly with `rev=1, edit=0` on every single PR (`0` false alarms).
4. **Why synthetic ~200–300 LOC crates still hit a ceiling effect (implication for Stage 3):**
   - Across Run 1 (`4` crates, ~80 LOC) and Run 2b (`4` crates, ~170–280 LOC, zero code hints), `deepseek-flash` achieved `24/24` (`0%` Arm B `DHR`) because the entire crate fits into a single context window and every symptom maps cleanly to 3–4 files.
   - To achieve statistical power (`Arm B DHR ≥ 20–30%`) without artificial traps, Stage 3 must evaluate **real historical PRs from multi-thousand-LOC open-source Rust repositories** (where pre-existing tests, deeper call graphs, and non-obvious cross-module invariants naturally produce CI-green hidden defects).
