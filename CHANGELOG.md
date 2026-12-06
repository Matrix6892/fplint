# Changelog

## 0.9.1 — 2026-12-06

### Fixed
- **`fplint review` stdlib panic classification:** treat deterministic runtime bounds, UTF-8 char-boundary, arithmetic-overflow, and capacity-overflow panics reported inside `library/core/` or `library/alloc/` (e.g., `library/core/src/slice/index.rs`) as `confirmed-regression (prod-panic)` instead of misclassifying them as `inconclusive` test-harness failures.
- **`fplint review` `next_action` with secondary `inconclusive` tests:** when confirmed regression test(s) already prove the fix, report secondary `inconclusive` tests alongside the confirmed regression instead of prompting unnecessary retry loops.

## 0.9.0 — 2026-12-06

### Added
- **Compiler-enforced pure-crate boundaries (`fplint init --boundaries`, `pure_crate_allowlist`, `fplint doctor`):**
  - Transitive dependency auditing over `cargo metadata`'s resolved dependency graph, respecting Cargo features, targets, and `lib`/`bin` shared-dependency boundaries (ignores `dev-dependencies`).
  - `pure_crate_allowlist` in `fplint.toml` to restrict transitive dependencies of pure crates.
  - `fplint init --boundaries` scaffolding for `fplint.toml`, curated `clippy.toml` disallowed-items policy, and crate-level `#![forbid(...)]` guidance.
  - `fplint doctor` audit classifying crates as `ambient-policy-checked` vs `path-heuristic`, inspecting both crate attributes (`#![forbid(...)]`) and Cargo manifest lints (`[lints]` and `[workspace.lints]`, explicitly flagging `deny` vs `forbid`).
- **Pre-registered Arm B vs Arm C benchmark harness (`eval/bc_pilot/`):**
  - Frozen protocol in `docs/BENCHMARK_BC.md`, deterministic hidden-oracle adjudicator (`eval/bc_pilot/adjudicator/run.py`), analyzer (`eval/bc_pilot/analyze.py`), and Gvidon DeepSeek Run 1 pilot report (`eval/bc_pilot/REPORT.md`).

### Fixed
- **`fplint review` on Rust `<1.73`:** parse multi-line legacy `assert_eq!` panic headers (`panicked at '...\n left: ...\n right: ...', file:line:col`) so counterfactual reviews do not misclassify them as `inconclusive`.
- **`fplint review` `next_action` clarity:** when confirmed regression test(s) coexist with additional `unchanged-behavior` tests, explicitly mark the `unchanged-behavior` tests as supplementary instead of prompting unnecessary re-runs.

## 0.8.0 — 2026-12-06

- Zero-init counterfactual patch review (`fplint review HEAD`, `<base>..<head>`, `--merge-base`).
- Honest source-level call and effect graph (`fplint map`, `fplint graph`, `fplint context`) preserving `UNKNOWN` alongside observed effects.
- Executable two-patch demo (`eval/demo/run.py`).
