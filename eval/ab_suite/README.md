# Paired Rust agent pilot

Six independent standard-library crates cover the six task families in `docs/METRICS.md`. This pilot uses T0 for vanilla Cargo and T2 for the candidate fplint plus AGENTS.md v2. The larger study in that document uses different arm labels and requires 60 independent tasks.

## Run a pair

1. Freeze the suite revision, candidate binary and AGENTS.md v2 digest before collecting submissions. Keep the model, tokenizer, toolchain, budgets, hardware and non-treatment instructions identical across arms. Use a recorded random seed to choose arm order within each task.
2. Give each agent a fresh standalone checkout containing **only** its task directory from `tasks/`, outside any parent instruction tree. Supply its PROMPT.md verbatim to both arms. T0 gets Cargo. For T2, put the frozen candidate on PATH and copy the frozen AGENTS.md v2 and the two files from `policy/` into the checkout. Use separate contexts with no access to sibling agents, the suite checkout, grader, references or prior results.
3. At first declared readiness, freeze the complete working crate (including added tests) in `runs/t0/<task_id>/` or `runs/t2/<task_id>/`. Record timeouts and incomplete attempts too. For a second checkpoint or another paired seed, make a separate runs directory. Score offline after both submissions have been frozen.
4. From the repository root, run the controls and then grade. The scripts use only the Python standard library. The grader requires Git, stable Cargo/Rust with Clippy, and a candidate fplint supporting JSON reports and `verify --mutate`.

```sh
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
uv run --no-project eval/ab_suite/verify_suite.py
uv run --no-project eval/ab_suite/grade.py --runs-dir /path/to/runs \
    --fplint /absolute/path/to/candidate/fplint --out /path/to/report.json
```

Plain Python 3.9+ can run either script directly. Grade trusted agent code on a disposable worker with resource and access limits. Each subprocess uses one Cargo build job, offline mode and a 60-second timeout (240 seconds for the entire mutation pass).

## Read the score

The scorer receives a neutral temporary crate path and task ID. The caller joins arm labels and operator observations after scoring. The grader creates a local Git baseline from the frozen starter for changed-line analysis. It measures both arms with the same lint policy and runs submitted tests, both lint modes and mutation verification **before** copying the oracle to `tests/hidden_acceptance.rs`. Each reference directory is a private overlay on its corresponding starter.

* **Accepted** requires successful submitted tests and every named hidden test passing. The per-case JSON records compiler failures, timeouts, partial passes, and individual hidden outcomes. Missing submissions stay in the denominator. This is a checkpoint acceptance rate; interpreting it as first-pass verification requires a first-ready snapshot.
* **Mutant survival** is survived / (survived + killed) on changed production lines, using submitted tests. Invalid mutants and timeouts are recorded separately. An empty denominator has no rate. A missing mutation summary is null; inspect the verify report for the cause. A lint violation can coexist with functional acceptance.
* **Suppressions** are textual occurrences of Rust allow/expect attributes and fplint allow comments in submitted Rust files. Raw and compact diagnostic byte totals cover complete full-mode telemetry samples. The compression ratio is volume-weighted and does not assess whether a diagnostic preserved its cause.
* **Effort** comes from optional sibling `<task_id>.meta.json` with numeric `wall_ms`, `turns`, and `tokens`. Use sibling `<task_id>.telemetry.jsonl` or in-crate `.telemetry.jsonl`. Native fplint events supply full-mode diagnostic sizes. An operator may also emit one `{"event":"attempt"}` per attempt, one `{"event":"fix_cycle"}` per repair iteration and `{"backtrack_tokens":12}` per forced edit (including zero for append-only edits). Measure depth from the accepted model-token frontier. Missing observations remain null; the Markdown effort totals include recorded observations only.

The packet task's reverse-scale channel flag makes signed division overflow observable while preserving the unsigned wire divisor. The retry purity check scans explicit forbidden paths under `src/domain/`; it does not resolve aliases. The zero-copy check measures fresh allocations on the parser thread and compares both field pointers with their input offsets. Reallocation of the output vector is allowed.
