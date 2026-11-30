# fplint v0.5.0 · Autoregressive-Native Rust

fplint gives a Rust coding agent a local repair signal after an edit and a project-wide verdict before handoff. The short [project prompt](AGENTS.md) keeps track of sealed signatures, ownership and open obligations. Clippy and the single-file rules supply the details at the point of failure.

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

Signature indexing and repair packets run automatically on supported compiler diagnostics. Exit 0 means the requested checks completed without blocking findings, 1 reports a code or policy failure, and 2 means analysis could not complete. A fast check covers the selected source. Use full checks and behavioral tests for handoff.

## Policy and diagnostics

| Decision | Evidence in a repair |
| --- | --- |
| P1 · Contract | A location and obligation for each unfinished body. |
| P2 · Failure | A typed error path; Clippy checks unwrap, panic and discarded results. |
| P3 · States | Exhaustive enum handling, validated construction and checked deserialization. |
| P4 · Bounds | A conversion with an explicit range guarantee. |
| P5 · Ownership | The owner of shared state and the lifetime of a view. Borrow-conflict repairs should identify the value needed after the mutation. |
| P6 · Effects | Effectful calls at adapter boundaries; pure decisions receive data, time and config. |
| P7 · Stages | A local boundary for a long chain or body when it improves verification. |

[fplint.toml](fplint.toml) selects the autoregressive profile, `domain` and `core` purity directories, opt-in pure crates, a four-adapter limit and a 160-token packet budget. The `[rules]` table marks blocking rules with `error` and advisory rules with `advice`. [clippy.toml](clippy.toml) gives actionable reasons for seven disallowed types and methods. Use a scoped `#[expect(lint, reason = "…")]` or a reasoned comment for a custom rule. Syntax-based checks have single-file visibility; calls through dependencies can hide effects.

## Measure a change

```sh
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
cargo build --release --locked
python3 eval/run_bench.py --bin-a /path/to/fplint-v0.1 --bin-b target/release/fplint
```

The command prints a Markdown comparison and writes `eval/results.json` with per-case evidence. A baseline-only run accepts `--bin /path/to/fplint-v0.1`. The [ground truth](eval/manifest.json) covers failure exits, labeled rules, compiler cascades, borrow conflicts and test integrity. The runner also measures fast CLI latency over 20 samples. The [recorded v0.1 run](eval/baseline-v0.1.json) includes the compiler and binary identities.

The [validation protocol](docs/METRICS.md) defines the denominators, the held-out 60-task study, and the threshold for keeping a rule. The [manifesto](docs/MANIFESTO.md) defines Backtrack Depth, the verification questions and the six invariants. Shell adapters and setup instructions are available for [Codex, T3 Code and Claude Code](hooks/codex-hook.md) and [Cursor](hooks/cursor-rules.md).
