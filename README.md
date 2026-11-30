# Fplint (`0.7.0`) · Transformer-Native Rust

> Programming languages were built for human minds. Transformers attend across finite context windows and generate token by token. Fplint shapes Rust codebases so attention is spent on local invariants instead of hidden state, cross-file side effects, and noisy compiler dumps. Part of the [**Quiet Latch**](https://github.com/Matrix6892/quiet-latch) suite.

Fplint gives a Rust coding agent a compact repair signal (~160-token budget) after every edit, builds a zero-dependency **cross-file semantic call & effect graph** (`fplint graph` + enriched `fplint context`), catches **transitive impurity leaks** (`pure-transitive-effect`), seals public signatures against silent API drift, and verifies tests with cross-platform counterfactual Mutant Schemata on real multi-dependency workspaces. Zero runtime dependencies (`[dependencies]` is empty) — builds in seconds and runs completely offline on Linux, macOS, and Windows.

> **Independent Benchmarks & Feedback Welcomed:** Fplint is designed to deliver lower context usage, fewer agent mistakes, and higher Rust code quality. Independent benchmarks, third-party checks, and candid feedback are warmly welcomed.

## Run in a Cargo project

```sh
rustup component add clippy
cargo install --path .
cd /path/to/your/project
fplint init                        # install project configuration
fplint doctor                      # inspect toolchain and Clippy policy
fplint map src                     # 8x+ compressed project skeleton (~20ms)
fplint graph                       # cross-file call & effect graph + leak report
fplint graph SYMBOL                # callers, callees, effect trace, tests for a symbol
fplint context src/lib.rs:42       # budgeted semantic packet (contract, effects, callers, callees, types, tests)
fplint --no-clippy src/domain.rs   # fast loop for an edited file
fplint check                       # full check; bare fplint is equivalent
fplint check --format json         # machine-readable report
fplint check --telemetry run.jsonl
fplint stats run.jsonl
fplint seal                        # record public signatures
fplint seal --check                # check for drift
fplint seal --reopen NAME --reason "why the contract changed"
fplint obligations --format json   # list unfinished bodies
fplint verify                      # verification gate
fplint verify --counterfactual --mutate --jobs 2 --base HEAD
cargo test
```

Signature indexing and repair packets run automatically on supported compiler diagnostics. Exit `0` means the requested checks completed without blocking findings, `1` reports a code or policy failure, and `2` means analysis could not complete (never faked as green).

## Seven Principles (`P1–P7`)

| Decision | Evidence in a repair |
| --- | --- |
| P1 · Contract | A location and obligation for each unfinished body (`todo!`, `unimplemented!`). |
| P2 · Failure | A typed error path; Clippy checks `unwrap`, `expect`, panic, and discarded results. |
| P3 · States | Exhaustive enum handling, cross-file `TryFrom` validated construction, and checked deserialization. |
| P4 · Bounds | Granular numeric cast checks (`cast_possible_truncation`, `cast_sign_loss`, `cast_possible_wrap`, `cast_lossless`) by default; total `as_conversions` in `--profile strict`. |
| P5 · Ownership | Explicit shared-state owners (`disallowed-types`) and exact borrow-conflict coordinates; `struct-lifetime` pruned in `autoregressive` default and kept in `strict`. |
| P6 · Effects | Alias-aware `pure-io` plus cross-file `pure-transitive-effect` propagation across call graphs (`domain`/`core` cannot hide I/O behind helper wrappers). |
| P7 · Stages | Local boundaries for long iterator chains (`long-chain`, excluding pure `Option`/`Result` monadic pipelines) and oversized functions. |

[fplint.toml](fplint.toml) selects the `autoregressive` profile, `domain` and `core` purity directories, expanded `forbidden_io_crates`, a four-adapter limit, and a 160-token packet budget. [clippy.toml](clippy.toml) gives actionable reasons for disallowed types and methods. Shell adapters and setup instructions are available for [Codex, T3 Code, and Claude Code](hooks/codex-hook.md) and [Cursor](hooks/cursor-rules.md).

## Measure a change

```sh
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
cargo build --release --locked
python3 eval/run_bench.py --bin-a /path/to/fplint-v0.1 --bin-b target/release/fplint
```

See [eval/manifest.json](eval/manifest.json), [docs/METRICS.md](docs/METRICS.md), and [docs/MANIFESTO.md](docs/MANIFESTO.md) for the evaluation protocol, denominators, and invariants.

## License

Source-available under the [**Quiet Latch Source-Available Non-Commercial License (No Code Reuse)**](LICENSE). Free to read, compile, and run locally for non-commercial use; no code reuse or redistribution; commercial use requires a paid commercial license.
