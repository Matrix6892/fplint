# Direction & Release Plan (`0.8.0` / `0.9.0`)

## 1. Identity

**`fplint` is an engineering harness for Rust repositories written and maintained with coding agents.**

It delivers three concrete capabilities:
1. **Diff-centric patch review (`fplint review`):** For any agent-produced patch, report what contracts changed, who calls them, specific suspicious test edits, and which test actually fails on `<base>` and passes on the candidate.
2. **High-SNR agent perception (`map`, `context`, `graph`, `repair`):** Compress compiler cascades and codebase skeletons so agents orient quickly without burning context, while clearly separating facts from heuristics.
3. **Anti-rot architectural & lint policy (`fplint check`, `fplint init --boundaries`):** Stop type-invariant and boundary erosion over long sequences of agent PRs (`serde-bypass`, `public-validated-field`, curated Clippy policy, crate-level ambient-API boundaries).

### Epistemic rule (non-negotiable)

**A heuristic is never presented as a proof, and a single verdict never hides missing evidence.**
Every claim `fplint` makes explicitly separates:
- **Verified / Checked** — backed by `rustc`, Clippy HIR, `cargo metadata`, or a reproducible test run with recorded SHA and failure cause;
- **Heuristic** — best-effort lexical/graph analysis, explicitly labeled as such;
- **Unknown / Partial / Inconclusive** — explicitly naming what could not be resolved, what checks were skipped, or why a counterfactual run could not isolate the change.

### What `fplint` is NOT

- **Not a "functional dialect" of Rust.** We do not push models out-of-distribution with exotic idioms, forced `#![no_std]`, or non-idiomatic functional style. We keep agents inside *clean, idiomatic production Rust* by subtracting known footguns.
- **Not a ceremonial agent workflow.** Coding agents are trained on short `read -> edit -> check/test -> fix` loops. Mandatory multi-step rituals (`todo!()` stubbing, `seal`/`reopen` logs, obligation checklists) are removed from the default path and kept strictly opt-in.
- **Not a reimplementation of `rustc` or `cargo-semver-checks`.** Zero runtime dependencies (`[dependencies]` stays empty) remains a strength: proofs come from invoking `cargo`/`clippy`/`test`, while the built-in lexer/graph stays fast, offline, and honestly scoped.

---

## 2. Adoption Ladder

`fplint` scales from zero-setup patch review to compiler-checked boundaries:

1. **Step 1 — Zero-setup patch review (`fplint review`, target: `0.8.0`):** Works immediately on any existing Rust repo without `fplint init`. Primary entry point for `README.md` and demos.
2. **Step 2 — Policy gate (`fplint check`, existing + sharpened in `0.8.0`):** Adds curated Clippy lints, `serde-bypass`, `public-validated-field`, test-edit auditing, and compact `repair` packets in edit loops and CI.
3. **Step 3 — Architectural boundaries (`fplint init --boundaries`, target: `0.9.0`):** Sets up crate-level ambient-API policies (`pure_crates` in a workspace, or pure-dependency `lib`/`bin` splits) checked by Clippy HIR + `cargo metadata`.

---

## 3. Data Models & Contracts

### 3.1 Separate Policy Status from Call-Effect Observations

A single mutually exclusive `EffectStatus` enum loses facts (for example, a function inside a policy-checked crate can still call an injected `W: Write` or `fn() -> Instant`, or have both a known direct effect and an unresolved indirect call). `graph`, `context`, and `map` must track **two orthogonal dimensions**:

1. **Policy status (`PolicyStatus`):**
   - `ambient-policy-checked` — the crate is verified in the selected build with:
     - `#![forbid(unsafe_code)]`,
     - `#![cfg_attr(not(test), forbid(clippy::disallowed_methods, clippy::disallowed_types, clippy::disallowed_macros))]`,
     - curated `clippy.toml` blocking ambient `std` I/O/time/env/process/thread/global-lock APIs,
     - transitive dependency allowlist via `cargo metadata` (for a workspace `pure_crates` member, or for a single-package `lib`/`bin` split only when *all* shared `[dependencies]` pass the allowlist).
     - **Explicitly documented residual scope** (never hidden): `ambient-policy-checked` checks access to listed ambient APIs in the compiled crate; effects passed via explicit parameters (`impl Write`, `impl Clock`, `fn() -> T`) are intentionally allowed and visible in the signature. Residual gaps outside Clippy's `disallowed-*` list (`static` atomics, `build.rs`, compile-time `env!()` / `include_str!()`, FFI via dependencies outside allowlist) are documented explicitly in `doctor` and docs.
   - `path-heuristic` — file lives under `pure_dirs` in a crate without compiler-enforced boundaries.
   - `unconstrained` — shell / ordinary module.

2. **Call-effect observations (`EffectObservations`):**
   - `direct_effects: Vec<DirectEffect>` — observed direct ambient I/O / clock / forbidden-crate calls (`file:line`, symbol).
   - `transitive_effects: Vec<TransitiveEffect>` — resolved call chains reaching an observed direct effect.
   - `unresolved_calls: Vec<UnresolvedCall>` — indirect or unresolved calls (`file:line`, expression, reason such as `trait/generic method dispatch`, `fn-pointer / closure call`, `unresolved external call`).

**Rendering rules (including `map`):**
- `fplint map` (`src/domain/context.rs`) must **never** stamp `[PURE]` based solely on directory path (`is_pure_path`). It labels `pure_dirs` as `[PURE-DIR heuristic]` (or `[POLICY: ambient-checked]` when enforced) and never implies proven purity.
- `fplint graph` and `fplint context` never default a node to `PURE`. A node with zero detected effects and zero unresolved calls under `path-heuristic` renders as `no-detected-io (heuristic)`. A node with unresolved calls renders both any detected effects *and* `unknown: <expr> at <file>:<line> (<reason>)`.

**Noise control for `unresolved_calls`:**
- Even standard methods can execute arbitrary user code (`Option::map(f)` invokes `f`; `Vec<T>::clone()` invokes `T::clone`). Do **not** pretend standard methods are proven pure by silently dropping them from analysis.
- Instead, classify unresolved calls by signal tier (`high`: trait/I/O-bearing methods like `flush`/`write`/`read`/`open`/`send`/`spawn`/`exists`/`metadata`/`lock`, calls via `fn()`/`Fn*` parameters/locals, unresolved free/qualified non-std calls; `low`: standard container/value/combinator methods like `len`/`push`/`iter`/`map`/`clone`):
  - **JSON output** preserves full `unresolved_calls` (with tier/reason/location) so no fact is hidden.
  - **Compact output** surfaces `high`-signal unresolved calls explicitly and folds `low`-signal calls into a concise count/note.
- Benchmark noise reporting publishes **two ratios side-by-side** on `fplint` and `rust-csv`: (a) share of functions with *any* unresolved call, and (b) share of functions with a *surfaced compact warning* — so display folding is never mistaken for stronger static analysis.

---

### 3.2 Separate Three Distinct Questions About Tests

Do not collapse unrelated test properties into one confidence scale:

| Question | Kind | What it actually proves |
| --- | --- | --- |
| Does this test mention/call the symbol statically? | `name-match` | Lexical navigation hint only (may not execute or assert on that symbol). |
| Does this test distinguish `<base>` from `<candidate>`? | `patch-differential` | Proves an observable difference for **the patch as a whole**, not necessarily for one isolated symbol when a patch edits multiple functions. |
| Does this test catch a break inside *this specific symbol*? | `symbol-killed-mutant` | Dynamic evidence linking the test to a specific function (killed a mutant in that symbol's span). |

**Test integrity & unchanged behavior:**
- `src/domain/diff/integrity.rs` does **not** claim to "prove tests were not weakened." It reports **specific observable test edits** with diff excerpts: `DeletedTest`, `IgnoredTest`, `ChangedAssertion`, `WeakAssertion`, `EmptyTest`, `HiddenProduction`.
- A new or modified test that passes on both `<base>` and `<candidate>` is reported neutrally as `unchanged-behavior` (normal and expected for pure refactors). It only blocks when the user explicitly requests regression proof (e.g., `fplint review --require-regression`).

---

### 3.3 Counterfactual Base Reconstruction & Failure Classification

The current verifier (`src/git.rs`, `src/verify_io.rs`) copies the candidate tree and reverts only `.rs` files, and `outcome()` treats any `test result: FAILED` as `Killed`. Both create false positives and must be replaced with an exact, reproducible protocol:

#### Base sandbox construction
1. **Resolve exact revision:** Resolve `<base>` to a full commit SHA and record it in the report (`base_sha`). Support two explicit diff modes:
   - **Local working-tree mode** (`fplint review HEAD`, default locally): compares working tree (or `--staged`) against `HEAD`.
   - **Commit/PR range mode** (`fplint review <base>..<head>` or `fplint review --merge-base <target>`): compares committed `<head>` against `<base>` / merge-base so CI PR runs never see an empty diff.
2. **Checkout real base tree:** Materialize the sandbox from the actual `<base>` git tree (`Cargo.toml`, `Cargo.lock`, production `.rs`, production data/config assets all come directly from `<base>`).
3. **Overlay only the test portion of the patch:**
   - **In-file unit tests** (`#[cfg(test)]` modules / `#[test]` items inside `src/**/*.rs`): grafted into the `<base>` copy of those `.rs` files.
   - **Integration tests & declared test inputs:** `tests/**/*.rs` and declared test fixtures under `tests/` are overlaid so both `<base>` and `<candidate>` receive the exact same test input. Unrelated documentation edits (such as `README.md`) do not invalidate a reproducible test run; if a required test input is missing, its provenance is ambiguous, or `[dev-dependencies]`/manifest changes prevent building on `<base>`, the verdict is **`inconclusive`** naming the cause and affected files.
4. **Full provenance in output:** Every counterfactual result prints `base=<short-sha>` and the list of overlaid test files / grafted test blocks.

#### Base failure classification (replacing naive `FAILED -> Killed`)
`outcome()` must parse the actual test failure cause rather than treating every non-zero test exit as a confirmed regression:
- **`confirmed-regression (assertion)` (`patch-differential`):** An assertion macro (`assert!`, `assert_eq!`, `assert_ne!`, or `#[should_panic]` mismatch) failed inside the new/modified test, quoting the failing file:line and assertion message, **and** passed on `<candidate>`.
- **`confirmed-regression (prod-panic)` (`patch-differential`):** A panic originated inside production code (`src/...` — including unchanged downstream parsers triggered by changed callers) during the test on `<base>` and the test passed on `<candidate>`, quoting the exact panic location and message.
- **`inconclusive (<reason>)`:** Compile error on `<base>`, timeout, missing/ambiguous test input, or unattributed test-harness failure outside the tested call. Never reported as `confirmed-regression`.
- **`flaky`:** Reproducibility check — any `confirmed-regression` candidate must reproduce **2 of 2 runs** with the **same test name and the same failure location or message** on `<base>` (and pass 2 of 2 on `<candidate>`); any divergence is reported as `flaky`, never `confirmed-regression`.

#### `fplint review` CLI & CI contract
- Supports `--format compact|json` (JSON schema frozen before implementation).
- Exit codes:
  - `0` — review completed with no blocking policy violations.
  - `1` — explicit policy violation (including unmet `--require-regression` or policy-configured blocking test edits).
  - `2` — review itself could not complete (invalid git ref, tool error, unreadable scope).
- `ChangedAssertion` from `integrity.rs` is advisory/observational by default (fixing a wrong expectation or strengthening a check also alters an assertion); teams configure in policy which test-edit kinds block merge.

---

### 3.4 Fast-Mode Coverage (`--no-clippy`)

- Single-file fast mode (`fplint --no-clippy <file>`) must **never** report verdict `clean`.
- It always emits verdict **`partial`** with explicit `skipped: ["clippy", "typecheck", ...]`.
- To ensure cross-file leaks (`pure-transitive-effect`, e.g. `shell::setting()`) are caught **inside the edit loop** (~50–70 ms), single-file fast mode still loads/builds the lightweight project graph across workspace `.rs` files when editing a `pure_dirs` file (and returns exit `1` if a leak is detected).
- Exit codes remain post-edit-hook compatible (`hooks/post-edit.sh`): `0` when the requested partial scope has no blocking findings, `1` on blocking findings (local or cross-file leak), `2` on tool/scope failure. CI/handoff gates require verdict `clean`, never `partial`.

---

## 4. Release `0.8.0` Scope (Focused, Zero-Init Review Release)

`0.8.0` ships **one complete, trustworthy workflow on any existing Rust repository without requiring `fplint init`**:

1. **Honest `graph`, `context`, `map`, and `partial` fast mode:**
   - Implement orthogonal `PolicyStatus` + `EffectObservations` (`direct`, `transitive`, `unresolved_calls`).
   - Remove default `EffectStatus::Pure` and directory-only `[PURE]` in `map` (`src/domain/context.rs`).
   - Split pure std methods from effect-bearing trait methods in `src/domain/graph/calls.rs` to prevent `unresolved_calls` noise explosion.
   - Tag test links in `graph`/`context` separately (`name-match`, `patch-differential`, `symbol-killed-mutant`).
   - Run cross-file graph on single-file `--no-clippy` edits of pure modules and emit verdict `partial` with explicit `skipped` list.
2. **`fplint review [base|base..head]`:**
   - Single command requiring no prior `fplint init`: prints base SHA/range, changed symbols/signatures, known callers, effect observations (`direct`/`transitive`/`unresolved`), specific test edits from `integrity.rs` (with diff snippets), classified counterfactual results (`confirmed-regression (assertion|prod-panic)` / `unchanged-behavior` / `inconclusive` / `flaky`), and one concise recommended next action.
   - Implement real `<base>` tree checkout + explicit test/fixture grafting + failure classification + 2/2 reproducibility check.
   - Support both working-tree (`review HEAD`) and PR/CI range (`review <base>..<head>` / `--merge-base <branch>`).
3. **Simplification & executable README demo:**
   - Trim `AGENTS.md` to ~10–15 lines for the standard agent loop (`map`/`context` -> edit -> `check` -> `review`/`verify`).
   - Move `seal`, `obligations`, and `long-chain` off the default path (opt-in only).
   - Add a **reproducible demo script (`eval/demo/`)** with two CI-green patches for the same bug:
     - Patch A: green in `cargo test`, but its test also passes on `base` (`unchanged-behavior`).
     - Patch B: green in `cargo test`, and `fplint review` shows the exact failing assertion on `base` (`confirmed-regression (assertion)`).
   - Rewrite `README.md` around `fplint review` and `eval/demo/`, removing unproven token/accuracy promises and "Transformer-Native dialect" claims.
4. **Hygiene:**
   - Move wall-clock latency assertions (`50 ms`, `4 s`) out of `cargo test` into a dedicated benchmark harness.

---

## 5. Release `0.9.0` Scope (Compiler-Enforced Boundaries & Longitudinal Proof)

Deferred cleanly from `0.8.0` so Cargo features/targets/dependency complexity does not block `review`:

1. **`fplint init --boundaries` & transitive `pure_crates` allowlist:**
   - Upgrade `check_pure_crate_deps` (`src/domain/metadata.rs`) to transitive dependency allowlists over `cargo metadata`'s resolved graph (handling features, targets, and `lib`/`bin` shared-dep detection).
   - Generate curated `clippy.toml` (`disallowed-methods`, `disallowed-types`, `disallowed-macros` with explicit `std` item paths — never module paths like `"std::fs"`) and guide `#![cfg_attr(not(test), forbid(...))]` + `#![forbid(unsafe_code)]`.
   - Upgrade `fplint doctor` to audit and report `ambient-policy-checked` vs `path-heuristic`, listing exact missing prerequisites and documented residual exclusions.
2. **Longitudinal benchmark with pre-registered decision rule:**
   - Evaluate across **>= 4 independent multi-step chains** (e.g., 5–8 sequential PRs per growing multi-module codebase, avoiding single-chain error snowballing), comparing:
     - Arm A: `cargo` + short Clippy,
     - Arm B: `fplint` compression + policy (no `review`),
     - Arm C: **same policy + `fplint review`** (isolating the exact lift of `review`),
     - Arm D (0.9): full `fplint` (policy + boundaries + `review`).
   - **Pre-registered decision rule:** `fplint review` remains the primary product entry point only if Arm C vs Arm B reduces accepted patches with hidden defects by **>= 15% relative** (or catches >= 1 otherwise-merged regression/weak-test defect per chain on average) with total token overhead **<= 15%** per accepted patch. Otherwise re-scope `review` or pivot positioning based on observed lift.

---

## 6. Explicit Non-Goals

- **No migration to `syn` or `rustc_private`.** (`syn` cannot resolve types/traits; `rustc_private` pins nightly.)
- **No custom full-semver checker.** (Delegate full API compatibility to `cargo-semver-checks` if needed later.)
- **No `#![no_std]` requirement** for domain crates.
- **No new lint rules** unless backed by the Rule Survival Criterion in `docs/METRICS.md`.
- **No wall-clock timing thresholds** inside `cargo test`.

---

## 7. Definition of Done (`0.8.0`)

Every criterion below must be verified by automated tests and reproducible commands:

1. **Honest `graph`, `context`, and `map` (no false `PURE`, dual observations, transparent noise):**
   - On `rust-csv` revision `05612e87e6e92910d40d7214b70952b8434fef9b`, both `fplint graph` and `fplint context` point to the unresolved call `self.wtr.as_mut().unwrap().flush()` at `src/writer.rs:1084`, never `PURE`.
   - `fplint map` on a `pure_dirs` module outputs `[PURE-DIR heuristic]` (never `[PURE]` from directory path alone).
   - A function containing both a known ambient effect (e.g., `std::env::var`) and a call to a passed callback preserves **both** observations in `graph` and `context`.
   - Noise metrics publish **two ratios** on both `fplint` and `rust-csv`: share of functions with *any* unresolved call (preserved in JSON) and share of functions with a *surfaced compact warning* (target `< 25%` on `fplint`, `< 30%` on `rust-csv`).
2. **Fast edit loop catches cross-file leaks AND separates completeness from findings:**
   - In a single-crate `pure_dirs` layout with `domain -> shell::setting()`, running `fplint --no-clippy src/domain/mod.rs` **catches `pure-transitive-effect`**, prints the call chain to the effect, and returns exit `1` while independently recording `partial` coverage (`skipped: ["clippy", "typecheck"]`).
   - After removing the leak, `fplint --no-clippy src/domain/mod.rs` returns verdict **`partial`**, exit **`0`**, with `skipped: ["clippy", "typecheck"]` (never `clean`).
3. **Trustworthy `fplint review` across 4 real scenarios:**
   - **Scenario A (classic boundary bug `> 10` -> `>= 10`):** `fplint review HEAD` outputs base SHA, changed symbol, callers, and `confirmed-regression (assertion)` quoting the exact failing assertion on base (reproduced 2/2).
   - **Scenario B (mixed `.rs` + fixture/data change):** A patch changing both Rust code and a test/data fixture either overlays declared `tests/` fixtures with explicit provenance or reports `inconclusive` (never faking `confirmed-regression` from a `NotFound` / `No such file` panic!).
   - **Scenario C (committed PR range):** `fplint review <base>..<head>` works on committed branches (non-empty diff, exact `<base>` SHA).
   - **Scenario D (refactor / unchanged behavior):** A test passing on both base and candidate is reported as `unchanged-behavior` (non-blocking by default, blocking under `--require-regression`).
4. **Executable README demo:** Running the single command in `eval/demo/` reproduces the two-patch comparison (Patch A green in CI with `unchanged-behavior` vs Patch B green in CI with `confirmed-regression (assertion)`).
