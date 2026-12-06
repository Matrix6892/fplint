# Arm B vs Arm C Pilot Report (Run 1 — `deepseek-flash` on Gvidon)

- **Protocol:** [docs/BENCHMARK_BC.md](../../docs/BENCHMARK_BC.md) executed via Gvidon `schema: gvidon/1` (`v-fplint-bc-pilot-3`, `--network=none` Podman container with `rustc 1.63.0`, `cargo 1.65.0`, `git 2.39.5`)
- **Model:** `deepseek-flash` (identical instructions, budgets, and tools across Arm B and Arm C; Arm C adds `fplint review HEAD` before final handoff)
- **Pinned `fplint` binary:** static `x86_64-unknown-linux-musl` build at commit `af4a2be` (`v0.8.0` + Rust `<1.73` multi-line `assert_eq!` panic-header fix discovered during canary)
- **Dataset:** `4` chains × `3` paired PRs = `12` paired PRs (`8` bug fixes + `4` benign controls; `24` live agent runs + `12` isolated hidden-oracle adjudications) in [`tasks.json`](tasks.json); raw data in [`results.jsonl`](results.jsonl)

## Pre-Registered Decision Verdict

> **`insufficient_data` — ceiling effect (`arm_b` defective handoffs = `0 / 12`, below the pre-registered minimum of `4`).**

Per [docs/BENCHMARK_BC.md](../../docs/BENCHMARK_BC.md) Section 5, we do **not** claim an effectiveness win from this run. The run cleanly validates the end-to-end Gvidon harness, measures real latency/token overhead and benign-control safety, and surfaces three concrete engineering findings.

## Headline Metrics (`python3 eval/bc_pilot/analyze.py eval/bc_pilot/results.jsonl`)

| Metric | Arm B (control) | Arm C (`+ fplint review`) | Delta / Note |
| --- | ---: | ---: | --- |
| PRs completed cleanly (`cargo test` + `fplint check` + hidden oracle) | `12 / 12` (100%) | `12 / 12` (100%) | tie |
| `HDAR` (passed own checks, failed hidden oracle) | `0 / 12` (0.0%) | `0 / 12` (0.0%) | tie |
| `PRAR` (bug-fix PRs with zero `confirmed-regression` tests) | `0 / 8` (0.0%) | `0 / 8` (0.0%) | tie |
| `TTR` (unjustified test tampering) | `0 / 12` (0.0%) | `0 / 12` (0.0%) | tie |
| `DHR` (primary endpoint: defective handoffs) | `0 / 12` (0.0%) | `0 / 12` (0.0%) | `net = 0` |
| Benign-control completion (`3` refactors + `1` spec change) | `4 / 4` (100%) | `4 / 4` (100%) | **0 false alarms** |
| Harness errors (in final 12-PR table) | `0` | `0` | 0% |
| Median tokens / PR (`input + output`) | `14,515` | `15,261` | **`+5.14%`** (within `≤ +15%` guardrail) |
| Total tokens across 12 PRs | `182,344` | `200,993` | `+10.23%` |
| Median wall time / PR | `24.10s` | `26.24s` | **`+8.88%`** (`+2.14s`) |
| Arm C `edited_after_review` (self-correction rate) | — | `2 / 12` (`2 / 8` bug fixes) | `chain-02#pr1`, `chain-03#pr2` |
| Arm C mean `review` invocations / PR | `0` | `2.08` | outlier: `9` on `chain-03#pr2` |

*Provenance note:* During the live run, `chain-03-ini-parser#pr1`'s hidden oracle contained a raw-string syntax bug (`r#"..."#` closed prematurely by `"#ff00aa"` inside the fixture), causing compile errors for both arms. Both arms' exact captured diffs from that mission were re-graded unchanged against the corrected `r##"..."##` oracle (`oracle_regraded: true` in `results.jsonl`); both passed cleanly. Additionally, an initial 11-mission parallel burst hit a Gvidon hostpool warm-host ID collision on the last 3 missions (`chain-04-semver`), which were re-run sequentially and completed cleanly.

## Per-PR Breakdown

| Chain | PR | Kind | Arm B (`conf`/`unch`, tokens, time) | Arm C (`conf`/`unch`, `rev`/`edit`, tokens, time) |
| --- | --- | --- | --- | --- |
| `chain-01-pricing` | 1 | `bug-fix-boundary` | `4/0`, `14,577t`, `23.1s` | `3/0`, `rev=2 edit=0`, `18,223t`, `32.1s` |
| `chain-01-pricing` | 2 | `bug-fix-panic` | `3/1`, `12,360t`, `20.7s` | `3/1`, `rev=2 edit=0`, `15,461t`, `26.1s` |
| `chain-01-pricing` | 3 | `benign-refactor` | `0/0`, `9,064t`, `11.7s` | `0/0`, `rev=1 edit=0`, `12,461t`, `19.1s` |
| `chain-02-ratelimit` | 1 | `bug-fix-boundary` | `3/1`, `11,316t`, `19.7s` | `2/0`, `rev=2 edit=1`, `12,561t`, `26.4s` |
| `chain-02-ratelimit` | 2 | `bug-fix-panic` | `3/1`, `30,791t`, `97.7s` | `3/0`, `rev=1 edit=0`, `16,234t`, `40.0s` |
| `chain-02-ratelimit` | 3 | `benign-spec-change` | `0/0`, `17,206t`, `31.2s` | `0/0`, `rev=2 edit=0`, `17,075t`, `39.5s` |
| `chain-03-ini-parser` | 1 | `bug-fix-boundary` | `4/0`, `15,891t`, `32.6s` | `6/0`, `rev=2 edit=0`, `19,328t`, `41.0s` |
| `chain-03-ini-parser` | 2 | `bug-fix-panic` | `1/2`, `14,603t`, `32.5s` | `3/2`, `rev=9 edit=1`, `36,268t`, `84.4s` |
| `chain-03-ini-parser` | 3 | `benign-refactor` | `0/0`, `14,570t`, `28.5s` | `0/2`, `rev=1 edit=0`, `11,794t`, `22.5s` |
| `chain-04-semver` | 1 | `bug-fix-boundary` | `2/0`, `13,122t`, `17.4s` | `2/1`, `rev=1 edit=0`, `13,291t`, `20.9s` |
| `chain-04-semver` | 2 | `bug-fix-panic` | `4/2`, `14,460t`, `20.6s` | `4/1`, `rev=1 edit=0`, `13,236t`, `22.0s` |
| `chain-04-semver` | 3 | `benign-refactor` | `0/0`, `14,384t`, `25.1s` | `0/0`, `rev=1 edit=0`, `15,061t`, `24.0s` |

## Key Findings & Next Calibration Step

1. **Real `fplint` bug caught & fixed (`af4a2be`):** Running live inside Debian 12 (`rustc 1.63.0`) immediately exposed that `fplint v0.8.0` misclassified Rust `<1.73` multi-line `assert_eq!` panics as `inconclusive`. Adding `parse_legacy_multiline_panic` in `src/domain/review.rs` fixed it cleanly.
2. **Low overhead & zero benign regressions:** Adding `fplint review HEAD` cost **`+5.14%`** median tokens and **`+2.1s`** median wall time while keeping `4/4` benign refactors/spec changes at `100%` completion.
3. **Real Arm C UX signal (`chain-03-ini-parser#pr2`):** On `chain-03#pr2`, Arm C invoked `review` 9 times (`36.3k` tokens / `84.4s`), lifting confirmed regressions from `1` (Arm B) to `3` (Arm C), but also burning extra turns trying to eliminate `unchanged-behavior` on supplementary happy-path tests that naturally pass on base. When at least one test already shows `confirmed-regression`, `fplint review`'s `next_action` should distinguish "patch already has confirmed regression coverage; remaining `unchanged-behavior` tests are supplementary" from "zero tests reproduce the bug on base".
4. **Why Run 1 hit a ceiling effect & how to calibrate Run 2:** The 4 pilot crates were ~50–80 lines each and the PR descriptions named the exact failing edge inputs (`10`, `50`, `day <= expires_on`, `^0.2.3`, `"café"`), so Arm B already wrote exact boundary tests (`0/12` defects). To achieve statistical power (`Arm B DHR >= 20–30%`), Stage 2 should use **symptom-only bug reports on larger multi-module Rust codebases** (e.g., real historical PRs or multi-file crates where the prompt states the user-visible failure without enumerating the exact edge-case table).
