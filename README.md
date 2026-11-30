# Fplint (`0.6.0`) · Autoregressive-Native Rust

> Programming languages were built for human minds. AI thinks token by token. Fplint squeezes the maximum out of that difference for Rust. Part of the [**Quiet Latch**](https://github.com/Matrix6892/quiet-latch) suite.

Fplint gives a Rust coding agent a compact repair signal (~160-token budget) after every edit, seals public signatures against silent API drift, and verifies tests with counterfactual mutations. Zero runtime dependencies (`[dependencies]` is empty) — builds in seconds and runs completely offline.

> **Independent Benchmarks & Feedback Welcomed:** Fplint is designed to deliver lower context usage, fewer agent mistakes, and higher Rust code quality. Independent benchmarks, third-party checks, and candid feedback are warmly welcomed.

## Run in a Cargo project

```sh
rustup component add clippy
cargo install --path .
cd /path/to/your/project
fplint init                        # install project configuration
fplint doctor                      # inspect toolchain and Clippy policy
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
| P1 · Contract | A location and obligation for each unfinished body. |
| P2 · Failure | A typed error path; Clippy checks `unwrap`, panic, and discarded results. |
| P3 · States | Exhaustive enum handling, validated construction, and checked deserialization. |
| P4 · Bounds | A conversion with an explicit range guarantee (`From` / `TryFrom`). |
| P5 · Ownership | The owner of shared state and exact borrow-conflict coordinates instead of blind `.clone()`. |
| P6 · Effects | Effectful calls at adapter boundaries; pure decisions receive data, time, and config. |
| P7 · Stages | A local boundary for a long chain or body when it improves verification. |

[fplint.toml](fplint.toml) selects the autoregressive profile, `domain` and `core` purity directories, opt-in pure crates, a four-adapter limit, and a 160-token packet budget. [clippy.toml](clippy.toml) gives actionable reasons for disallowed types and methods. Shell adapters and setup instructions are available for [Codex, T3 Code, and Claude Code](hooks/codex-hook.md) and [Cursor](hooks/cursor-rules.md).

## Measure a change

```sh
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
cargo build --release --locked
python3 eval/run_bench.py --bin-a /path/to/fplint-v0.1 --bin-b target/release/fplint
```

See [eval/manifest.json](eval/manifest.json), [docs/METRICS.md](docs/METRICS.md), and [docs/MANIFESTO.md](docs/MANIFESTO.md) for the evaluation protocol, denominators, and invariants.

## License

Source-available under the [**Quiet Latch Source-Available Non-Commercial License (No Code Reuse)**](LICENSE). Free to read, compile, and run locally for non-commercial use; no code reuse or redistribution; commercial use requires a paid commercial license.
