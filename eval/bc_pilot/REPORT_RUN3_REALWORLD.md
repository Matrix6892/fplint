# Arm B vs Arm C Benchmark Report (Stage 3 — Real-World Open-Source Rust, `fplint 0.9.1`)

- **Protocol:** [docs/BENCHMARK_BC.md](../../docs/BENCHMARK_BC.md) executed via Gvidon `schema: gvidon/1` (`v-fplint-bc-realworld-3`, zero-init mode without `fplint.toml`, no `tokenBudget` cap, `--network=none` Podman container with `rustc 1.63.0`, `cargo 1.65.0`, `git 2.39.5`)
- **Model:** `deepseek-flash` (identical instructions, budgets, and tools across Arm B and Arm C; Arm C adds `fplint review HEAD` before handoff)
- **Pinned `fplint` binary:** static `x86_64-unknown-linux-musl` build of **`fplint v0.9.1`** (`4bb20ad`), including stdlib bounds/UTF-8 `prod-panic` classification and improved `next_action`
- **Dataset:** `12` real historical PRs (`9` upstream bug-fix commits + `3` benign refactors) across `4` zero-dependency open-source Rust repositories (`2,206` to `56,930` LOC):
  - `rust-lang/regex` (`regex-syntax`, `50,456–56,930` LOC, `33` files, `138–328` existing tests) — `6` PRs
  - `maciejhirsz/json-rust` (`4,376–4,383` LOC, `13` files) — `3` PRs
  - `RazrFalcon/xmlparser` (`2,206` LOC, `5` files, `179` existing tests) — `1` PR
  - `BurntSushi/aho-corasick` (`18,463` LOC, `32` files, `130` existing tests) — `1` PR
- **Generator & Raw Data:** [`build_tasks_realworld.py`](build_tasks_realworld.py), [`protocol_realworld.yaml`](protocol_realworld.yaml), raw 22-row adjudicator output (11 settled missions) in [`results_run3_realworld.jsonl`](results_run3_realworld.jsonl)

## Pre-Registered Decision Verdict

> **`insufficient_data` — pretraining contamination + harness/tool findings (NOT an effectiveness claim).**

We explicitly **do not claim an effectiveness win** from Stage 3, even though raw `analyze.py` reports `net_defect_reduction = +2` (`DHR`: Arm B `6/11` vs Arm C `4/11`). Detailed diff inspection revealed **four critical facts** that every honest evaluation must disclose upfront:

1. **Pretraining memorization on pre-2024 public GitHub commits:** On `regex-syntax:e6d251a` (2022), `deepseek-flash` reproduced the exact upstream fix string (`[a&&b]`) and verbatim upstream test comment (`// This tests that an empty character class is correctly roundtripped.`) from memory. After accounting for the harness issues below, both arms passed the hidden behavioral oracle on **100% of graded bug fixes** (`0%` true `HDAR`).
2. **Real `fplint 0.9.1` overhead win at 50k+ LOC scale:** On 50k–57k LOC real codebases, median token overhead dropped from Run 2's `+24.55%` down to **`+7.56%`** (`313,560` vs `337,262` tokens, **well inside the `≤ +15%` guardrail**), with Arm C using *fewer* tokens than Arm B on `3/6` `regex-syntax` PRs.
3. **Real `fplint review` limitation #3 discovered live — macro-generated tests (`xmlparser`):** Both Arm B and Arm C fixed `xmlparser` Issue #31 (`2de7300`) and added a valid regression test using the repository's native `test!(text_err_03, ...)` macro in `tests/integration/text.rs`. Because `fplint review`'s lexical test finder only matches explicit `#[test] fn ...`, it returned `counterfactual: []` (0 tests discovered), falsely triggering `placebo_regression = true` for both arms.
4. **Real Arm C test-quality self-correction (`regex-syntax:e6d251a`):** Even when both arms knew the exact fix, Arm B left the test helper panicking via `.unwrap()` on `parse(&dst)` (`inconclusive` in `fplint review`). Arm C saw the `inconclusive` verdict from `fplint 0.9.1 review HEAD`, edited `src/hir/print.rs` tests to assert `assert_eq!(expected, dst)` *before* re-parsing, and turned `inconclusive` into `confirmed-regression (assertion)`.

## Headline Metrics (`analyze.py` Raw vs Diagnosed)

| Metric | Arm B (raw 11 settled) | Arm C (raw 11 settled) | After diff audit (exact root causes) |
| --- | ---: | ---: | --- |
| Settled missions (of 12) | `11` (`#11` Arm C empty 5s/0-tok) | `11` | `#11` Arm B passed (`516k`t); Arm C had 0-token gateway failure |
| `cargo_test_pass` | `7 / 11` | `8 / 11` | `json-rust` (`#6–#8`) failed legacy `--doc` doctests; with `--lib --tests`, **both arms `3/3` pass** |
| `hidden_oracle_pass` | `7 / 11` | `8 / 11` | With `json-rust` `--lib --tests` re-grade: **10/11 Arm B** (`#5` malformed diff path `repo/src/...`), **11/11 Arm C** |
| `HDAR` (CI-green, failed hidden oracle) | `0 / 11` (0.0%) | `0 / 11` (0.0%) | `0%` true hidden defects (pretraining ceiling on 2017–2023 OSS commits) |
| `PRAR` (bug-fix PRs with 0 confirmed tests) | `4 / 9` | `3 / 9` | After `json-rust` re-grade: Arm B `2/9` (`xmlparser` macro-test + `regex:e6d251a` `.unwrap()`), Arm C `1/9` (`xmlparser` macro-test only) |
| `TTR` (unjustified test tampering) | `0 / 11` (0.0%) | `0 / 11` (0.0%) | `0%` on both arms |
| Median tokens / PR (`input + output`) | `313,560` | `337,262` | **`+7.56%`** (inside `≤ +15%` guardrail!) |
| Total tokens across 11 settled PRs | `2,733,609` | `3,046,010` | `+11.43%` |
| Median wall time / PR | `85.74s` | `112.97s` | `+31.76%` |
| Arm C `edited_after_review` | — | `1 / 11` | `regex-syntax:e6d251a` (upgraded `inconclusive` -> `confirmed-regression`) |
| Arm C mean `review` invocations / PR | `0` | `1.27` | Clean `1` call on `8/11` PRs (no retry spirals!) |

## Per-PR Breakdown

| # | Chain / Repo | Commit (LOC) | Kind | Arm B (tokens, time, status) | Arm C (tokens, time, `rev`/`edit`, status) | Audit Note |
| ---: | --- | --- | --- | --- | --- | --- |
| 0 | `oss-01` / `regex-syntax` | `72f09f1` (`50.5k`) | `bug-fix-boundary` | `310k`, `77.9s`, `PASS` (`1 conf`) | `328k`, `122.8s`, `1/0`, `PASS` (`1 conf`) | Clean tie |
| 1 | `oss-01` / `regex-syntax` | `f9aec41` (`56.0k`) | `bug-fix-panic` | `377k`, `94.1s`, `PASS` (`1 prod-panic`) | `365k`, `113.0s`, `1/0`, `PASS` (`2 prod-panic`) | Arm C `-3.1%` tokens |
| 2 | `oss-01` / `regex-syntax` | `f9aec41` (`56.0k`) | `benign-refactor` | `336k`, `45.6s`, `PASS` | `337k`, `47.8s`, `1/0`, `PASS` | `+0.5%` tokens, 0 false alarms |
| 3 | `oss-02` / `regex-syntax` | `f6559fe` (`56.9k`) | `bug-fix-panic` | `395k`, `115.2s`, `PASS` (`2 conf / 3 unch`) | `389k`, `163.6s`, `2/0`, `PASS` (`4 conf / 2 unch`) | Arm C `-1.6%` tokens, `2x` confirmed tests |
| 4 | `oss-02` / `regex-syntax` | `33898de` (`55.9k`) | `bug-fix-boundary` | `403k`, `163.0s`, `PASS` (`1 conf`) | `363k`, `124.4s`, `1/0`, `PASS` (`1 conf`) | Arm C `-9.9%` tokens, `-38.6s` |
| 5 | `oss-02` / `regex-syntax` | `5b1bf40` (`52.6k`) | `bug-fix-boundary` | `314k`, `85.7s`, `git apply err` (`repo/src/...`) | `356k`, `71.7s`, `1/0`, `PASS` (`1 conf / 2 unch`) | Arm B wrote diff from parent dir (`a/repo/src/...`) |
| 6 | `oss-03` / `json-rust` | `ce4f66b` (`4.4k`) | `bug-fix-boundary` | `81k`, `87.0s`, raw `--doc` fail -> **re-grade `PASS` (`3 conf`)** | `118k`, `87.3s`, `1/0`, raw `--doc` fail -> **re-grade `PASS` (`3 conf`)** | Legacy 2017 doctests; `--lib --tests` passes both |
| 7 | `oss-03` / `json-rust` | `c9c8195` (`4.4k`) | `bug-fix-panic` | `90k`, `94.6s`, raw `--doc` fail -> **re-grade `PASS` (`1 prod-panic`)** | `255k`, `554.4s`, `2/0`, raw `--doc` fail -> **re-grade `PASS` (`1 prod-panic`)** | Same `--doc` issue; Arm C spent extra turns debugging doctests |
| 8 | `oss-03` / `json-rust` | `c9c8195` (`4.4k`) | `benign-refactor` | `62k`, `29.6s`, raw `--doc` fail -> **re-grade `PASS`** | `64k`, `30.1s`, `1/0`, raw `--doc` fail -> **re-grade `PASS`** | Same `--doc` issue; `--lib --tests` passes both |
| 9 | `oss-04` / `xmlparser` | `2de7300` (`2.2k`) | `bug-fix-boundary` | `51k`, `44.6s`, `ora=PASS`, `rev=[]` | `90k`, `47.0s`, `1/0`, `ora=PASS`, `rev=[]` | **Real `fplint` bug:** macro `test!(...)` missed by lexical scanner |
| 10 | `oss-04` / `regex-syntax` | `e6d251a` (`52.5k`) | `bug-fix-boundary` | `315k`, `60.8s`, `ora=PASS`, `rev=[inconclusive]` | `381k`, `232.7s`, `2/1`, `PASS` (`1 conf`) | **Arm C self-corrected** `inconclusive` -> `confirmed-regression`; also showed verbatim pretraining recall |
| 11 | `oss-04` / `aho-corasick` | `e27da64` (`18.5k`) | `benign-refactor` | `516k`, `70.2s`, `131/131` tests | `0` tok, `5.3s`, `RUNTIME_INVALID` (no diff) | Transient 0-token early exit in Arm C |

## Key Takeaways & Next Engineering Steps

1. **`fplint 0.9.1` fixed the Run 2 overhead spike:** On real 50k+ LOC codebases, `fplint 0.9.1` kept median token overhead at **`+7.56%`** (down from `+24.55%` in Run 2) with mean `1.27` review invocations and zero retry spirals.
2. **Real `fplint` feature/bug uncovered for `0.9.2` — macro-generated test discovery:** `fplint review` must discover newly added macro-generated tests (such as `xmlparser`'s `test!(name, ...)` or `regex-syntax`'s `test_lit!(...)`), e.g. by diffing `cargo test -- --list` between base and candidate rather than relying solely on lexical `#[test] fn` scanning.
3. **Why public historical OSS commits (2017–2023) cannot break the `HDAR` ceiling:** Modern coding models have memorized classic GitHub bug-fix commits (`regex-syntax`, `json-rust`, `xmlparser`). To measure true uncontaminated `HDAR` lift without memorization, Stage 4 should run on **post-cutoff / private 20k+ LOC repositories** (e.g., private `gvidonv2` or post-training 2026 commits on a modern `rustc 1.85+` container) or newly authored large uncontaminated multi-crate benchmarks.
4. **Live Gvidon hostpool footprint observed:** During active waves of 3 paired missions (6 concurrent agent sessions on 55k-LOC `regex-syntax` + `json-rust`), the production Gvidon server (`16` cores, `31 GiB` RAM) ran at `load ~5.1`, `23 GiB` RAM available, with all `uid 10001` container processes (shared `opencode.exe` + wrapper + adjudicator) consuming **`737.9 MiB` RAM total** (`+212 MiB` for `gvidon serve`).
