# Paired Rust agent pilot

Twelve independent standard-library crates cover the six task families in `docs/METRICS.md`. This pilot uses T0 for vanilla Cargo and T2 for the candidate fplint plus AGENTS.md v2. The larger study in that document uses different arm labels and requires 60 independent tasks.

## Run a pair

1. Freeze the suite revision, candidate binary and AGENTS.md v2 digest before collecting submissions. Keep the model, tokenizer, toolchain, budgets, hardware and non-treatment instructions identical across arms. Use a recorded random seed to choose arm order within each task.
2. Export to a fresh directory outside any parent instruction tree. The exporter checks T0 and all its ancestors for AGENTS.md before copying task inputs. It supplies the frozen binary and policies to T2. Give each runner only its task and treatment-specific tools in a separate context. Use PROMPT.md verbatim and restrict access to sibling agents, the export root, suite checkout, grader, references and prior results.
3. At first declared readiness, freeze the complete working crate (including added tests) in `runs/t0/<task_id>/` or `runs/t2/<task_id>/`. Record timeouts and incomplete attempts too. For a second checkpoint or another paired seed, make a separate runs directory. Score offline after both submissions have been frozen.
4. From the repository root, run the controls and then grade. The scripts use only the Python standard library. The grader requires Git, stable Cargo/Rust with Clippy, and a candidate fplint supporting JSON reports and `verify --mutate`.

```sh
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
uv run --no-project eval/ab_suite/export_uncontaminated.py /absolute/new/export \
    --fplint /absolute/path/to/candidate/fplint --agents /absolute/path/to/frozen/AGENTS.md
uv run --no-project eval/ab_suite/verify_suite.py --fplint /absolute/path/to/candidate/fplint
uv run --no-project eval/ab_suite/grade.py --runs-dir /path/to/runs \
    --fplint /absolute/path/to/candidate/fplint --out /path/to/report.json
```

Plain Python 3.9+ can run these three scripts directly. Grade trusted agent code on a disposable worker with resource and access limits. Each subprocess uses one Cargo build job, offline mode and a 60-second timeout (240 seconds for the entire mutation pass).

## Read the score

The scorer receives a neutral temporary crate path and task ID. The caller joins arm labels and operator observations after scoring. The grader creates a local Git baseline from the frozen starter for changed-line analysis. It measures both arms with the same lint policy and runs submitted tests, both lint modes and mutation verification **before** copying the oracle to `tests/hidden_acceptance.rs`. Each reference directory is a private overlay on its corresponding starter.

* **Accepted** requires successful submitted tests and every named hidden test passing. For t9 it also requires the original manifest and a passing `fplint seal --check`. The per-case JSON records compiler failures, timeouts, partial passes, and individual hidden outcomes. Missing submissions stay in the denominator. First-pass verification requires a first-ready snapshot.
* **Mutant survival** is survived / (survived + killed) on changed production lines, using submitted tests. Invalid mutants and timeouts are recorded separately. An empty denominator has no rate. A missing mutation summary is null; inspect the verify report for the cause. A lint violation can coexist with functional acceptance.
* **Suppressions** are textual occurrences of Rust allow/expect attributes and fplint allow comments in submitted Rust files. Raw and compact diagnostic byte totals cover complete full-mode telemetry samples. The compression ratio is volume-weighted and does not assess whether a diagnostic preserved its cause.
* **Effort** comes from optional sibling `<task_id>.meta.json` with numeric `wall_ms`, `turns`, and `tokens`. Use sibling `<task_id>.telemetry.jsonl` or in-crate `.telemetry.jsonl`. Native fplint events supply full-mode diagnostic sizes. An operator may also emit one `{"event":"attempt"}` per attempt, one `{"event":"fix_cycle"}` per repair iteration and `{"backtrack_tokens":12}` per forced edit (including zero for append-only edits). Measure depth from the accepted model-token frontier. Missing observations remain null; the Markdown effort totals include recorded observations only.

The packet task's reverse-scale channel flag makes signed division overflow observable while preserving the unsigned wire divisor. The retry purity check scans explicit forbidden paths under `src/domain/` without resolving aliases. The t3 allocation check allows the output vector's initial allocation and growth, and compares field pointers with their input offsets. The t11 check requires zero allocations, including reallocation, across scanner creation and iteration. The t8 starter compiles and fails the ordering oracle. Its separate fixture must emit E0502 when compiled by `verify_suite.py`. Both t9 controls use the frozen seal.

## Rule ablation

Run the Python 3.11+ scorer against the pinned v0.6 executable.

```sh
uv run --no-project eval/run_ablation.py --bin /absolute/path/to/fplint
```

The scorer runs each policy across 27 dev labels, 16 blind labels, 12 reference crates and 10 defect controls. It edits one rule's severity in a scratch config and checks the actual JSON findings for baseline, off, error and advice. The three protected gates ignore overrides and must fire on their positive controls. Advisory findings count as signals. Corpus precision and FPR use explicitly benign labels, excluding documented exemptions. Recall requires all annotated lines. Reference friction counts crates with at least one finding. Defect lift counts labeled variant detections lost with the rule off. Latency is the median paired baseline minus off wall time after warm-up. In v0.6 filtering occurs after analysis, so timings include detection and subprocess overhead.

The Markdown ranking is printed and saved in `eval/ablation-v0.6.json`. A rule with positive signal earns KEEP_ERROR if it uniquely blocks a labeled defect and produces zero measured benign or reference findings. Other demonstrated signals receive KEEP_ADVICE, while rules with no demonstrated signal receive PRUNE_CANDIDATE. Protected gates that fire on their positive controls receive KEEP_ERROR. These verdicts screen the current fixtures. The paired-attempt criteria and uncertainty requirements in `docs/METRICS.md` still apply to claims about actual agent defects or token costs.
