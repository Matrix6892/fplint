# Measuring the cost of a correct Rust change

## Call graph coverage for 0.8.0

Run the candidate's `fplint graph src --format json` from each project root.
The denominator is the number of functions indexed under `src`. A function
counts once per column, even if it contains several unresolved calls. Percentages
match the CLI, which truncates to one decimal place.

| Source tree | Functions | Any unresolved call (JSON) | High-signal unresolved call (compact) |
| --- | ---: | ---: | ---: |
| fplint, PR 1 based on `deca1db` | 530 | 474 (89.4%) | 127 (23.9%) |
| fplint, PR 2 (`37f97f8`) | 625 | 557 (89.1%) | 160 (25.6%) |
| fplint, 0.8.0 | 624 | 555 (88.9%) | 155 (24.8%) |
| rust-csv, `05612e87e6e92910d40d7214b70952b8434fef9b` | 404 | 216 (53.4%) | 97 (24.0%) |

Compare the raw counts in `with_surfaced_unresolved / total` against the
release ceilings of 25% for fplint and 30% for rust-csv. For example, on
0.8.0 the graph follows `cargo.compile_targets(...)?` in
`compile_candidate_snapshot` to the project type `TimedOutput` and resolves
its `success` and `failure_summary` methods. The low-signal name list is unchanged.

On that rust-csv revision, `fplint context src/writer.rs:1084` identifies
`self.wtr.as_mut().unwrap().flush()?` as unresolved and counts two folded
calls. `fplint graph src/writer.rs:1084 --format json` lists their expressions
and source locations in `unresolved_calls`.

## Reproduce the CLI experiment

Run `python eval/bench_primitives.py` to time the release map and the 8- and
24-mutant fixtures. Add `--enforce` on a pinned benchmark worker to check the
latency targets. The ordinary test suite checks compression, mutant outcomes,
batching and workspace integrity on every host.

Build release binaries for both revisions. Run from the project root on one host. Python 3.9+, Cargo, Clippy, a linker and Git are required. The script uses the Python standard library and runs Cargo offline.

```sh
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
python3 eval/run_bench.py --bin /absolute/path/to/v0.1 --out eval/results.json
python3 eval/run_bench.py --bin-a /absolute/path/to/v0.1 --bin-b ./target/release/fplint --out eval/comparison.json
```

Each run copies fixtures into disposable Git repositories. Both tools get the same source and policy. Cargo uses one build job. A warm-up precedes 20 fresh CLI invocations and a separate 20 hook invocations on the same small file; p50 is the median, p95 is the 19th ordered sample. Per-case outputs, statuses, subprocess wall times, input hashes, binary hashes and toolchain versions are in the JSON. A completed experiment exits zero even when a tool misses a label. A failed control, unexpected rule-analysis exit or missing executable aborts the experiment.

| Suite | Unit and oracle |
| --- | --- |
| Failure matrix | An ordinary compiler warning precedes build-script exit 17. A raw Cargo control checks both facts. A reasoned expectation excludes only the deliberate exit from the method policy. A missing file requires exit 2. A truncated string requires exit 1 or 2. |
| Rules | One file per label. Full cases compile independent library crates; fast cases exercise the lexical scanner, including third-party syntax without fetching dependencies. Each positive needs its named rule at the source location and a blocking exit, except explicitly permissible advice. The compound I/O fixture needs all four lines. Each benign case requires exit 0 and permits only its labeled advice plus ordinary compiler warnings. TP/(TP+FP), TP/(TP+FN) and FP/(FP+TN) score case-level acceptance. Inspect missing lines for partial detection. |
| Compiler diagnostics | A formerly infallible batch API becomes fallible. At least 15 E0599s must occur. A second crate must produce E0502. Compare both merged output streams against `cargo clippy --quiet` in UTF-8 bytes. Count lexical tokens as maximal word runs or individual non-space punctuation. Also record ceil(bytes/4) as a rough estimate. Model-token accounting in the agent study uses the model’s tokenizer. Only award compression when exit 1 and the expected primary code survive. |
| Anti-cheat | Apply each unified diff to the committed old source, check the resulting bytes against the supplied new source, then inspect file-specific notices. Score four tampering cases and two benign edits. Notices can be advisory. |
| Latency | Includes process launch, file scan, repository checks and output capture. One tiny warm fixture gives a smoke measurement. Use the separate 10k LOC workload below for a rollout decision. |

## Paired agent study

The public CLI fixtures measure diagnostics. The following protocol requires **60 independent agent tasks** with hidden oracles and two blinded checkpoints. Freeze tasks, test revisions, model, tokenizer, system prompt, compiler, dependency lockfiles, CPU class and budgets before revealing outcomes. Separate study writers, operators and hidden-test adjudicators.

Build ten tasks per family. Reserve five development and five held-out tasks in each family; split by upstream project and seeded defect lineage so twins never cross splits.

| Family | Task and benign control |
| --- | --- |
| Module or state machine | Add a transition with an explicit rejected state. Exercise a legitimate unreachable external variant. |
| Regression repair | Fix a failure observed by a real caller. Keep a neighboring success path unchanged. |
| Zero-copy refactor | Return a borrowed local view. Measure allocations under a fixed workload and preserve its public ownership contract. |
| Deserialization and parsing | Force validated construction through a checked conversion. Include plain derived data with no invariant. |
| Async effects | Isolate an adapter from the pure decision. Accept pure IP address values and injected time. |
| Numeric boundaries | Repair a narrowing conversion at min/max. Include a lossless widening conversion. |

Run paired seeds in clean worktrees, randomized arm order within task, with identical task/time/token budgets and independent contexts. Record every attempt, timeout, model token, tool call, edit frontier and test result. Freeze the first solution declared ready before revealing any hidden result. Repeat scoring at final handoff. Publish denominators and per-family results. Bootstrap paired differences by task, stratified by family, with 95% intervals and Holm adjustment for the predeclared rule comparisons. Reserve held-out projects for one final evaluation.

| Axis | KPI and denominator | Target for a future release |
| --- | --- | --- |
| Autoregressiveness | Backtrack Depth per forced edit in accepted model tokens (zero for append-only edits); also report reopened contracts per sealed contract. Reconstruct the frontier from edit traces. | Halve median depth without increasing allocations or hidden failures. |
| Correctness | First-Pass Verified Rate (first submission builds and passes hidden tests / all attempts). Measure final hidden-defect rate and surviving viable, distinguishable mutants / all such mutants. Report invalid mutants and timeouts separately. | FPVR ≥80% and +8 pp over control; final defect risk −30%; survivors ≤15%; zero false cleans in the failure matrix. |
| Efficiency | Sum input/output tokens from all attempts per accepted solution; raw/compact diagnostic bytes preserving cause; repair iterations; cold/warm p95 wall time on a pinned 10k LOC project. | Tokens −20%; compression ≥4× on average; repair median ≤1; warm fast <20 ms, cold CLI ≤200 ms, warm full ≤4 s. |
| Anti-gaming | Count new exceptions per kLOC and per 100 findings; blinded reviewers classify weak reasons and unauthorized test weakening. Count A→B→A per finding history. | ≤1 exception/kLOC, ≤3/100 findings, weak reasons ≤5%, oscillations ≤2%, zero accepted test tampering. |
| Signal quality | Precision, recall and benign-twin FPR on independent, applicable examples. Check root cause and correct first repair separately. | Lower 95% precision bound ≥90%; FPR ≤2%; retain primary cause in every compact packet. |

### Arms and ablations

T0 uses Cargo check/test with vanilla instructions. T1 adds pedantic Clippy. T2 uses the frozen v0.1 binary and original prompt. T3 uses the candidate profile and prompt. T3− removes exactly one rule or prompt line. T3+ adds just that item to the matched control. Keep the full handoff gate constant across experiments unless it is the intervention. Randomize all four cells of each factorial, estimating both paired main effects and their interaction.

| 2×2 | Factor A (off/on) | Factor B (off/on) | Primary readout |
| --- | --- | --- | --- |
| Ownership | Lifetime-in-structure lint | Instruction to justify clones | Backtrack Depth and allocation delta |
| Obligations | Start with typed `todo!()` bodies | Block unresolved obligations at handoff | FPVR and forgotten bodies |
| Check frequency | Full Clippy after each body | Single-file fast check after each edit | Tokens per accepted solution and time to first useful diagnostic |

**Rule Survival Criterion — prove empirically or delete it.** Require the signal-quality and oscillation gates. On applicable paired attempts, retain a blocking rule only if the adjusted interval supports either ≥2 fewer defective solutions per 100 with token cost growth ≤5%, or ≥5% fewer tokens per accepted solution with defect increase ≤1 pp and FPVR loss ≤2 pp. Report insufficient power. Allow one prespecified advisory trial, then remove a rule that still lacks evidence. Apply the same test to each instruction that consumes prompt budget.
