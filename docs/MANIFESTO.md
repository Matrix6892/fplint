# Transformer-Native Rust (`fplint` 0.7)

**A finished step should stay finished, and local reasoning should stay local.** Transformers spend fixed attention capacity across every token in context. Hidden global state, implicit cross-file side effects, and raw compiler dumps force long-range attention jumps across distant files and inflate **Backtrack Depth** — the accepted tokens between the earliest forced edit and the former generation frontier.

Functional-core / imperative-shell Rust offloads attention from the model onto the type system and effect graph:

- **Pure domain cores (`P6`)** guarantee referential transparency locally AND transitively (`pure-io` + `pure-transitive-effect`), so an agent reading a domain function never has to chase hidden disk, network, or clock dependencies across five files.
- **Semantic reconnaissance (`map`, `graph`, `context`)** gives the model pre-computed callers, callees, effect propagation chains, referenced types, sealed signatures, and covering tests inside a strict token budget.
- **Sealed contracts (`P1`, `P3`)** fix public inputs, outputs, ownership on success and failure, and observable postconditions. A body starts as an explicit `todo!()` obligation and closes only when a boundary test kills counterfactual mutations.
- **Empirical rule calibration (`P4`, `P5`, `P7`)** keeps only high-signal constraints in the default `autoregressive` profile: granular lossy-cast checks instead of blanket `as_conversions`, iterator-only `long-chain`, and pruning `struct-lifetime` (per ablation evidence) while retaining strict checks under `--profile strict`.

## Three questions for the Verification Oracle

1. **Is the program valid in the requested scope?** Record which files and Cargo packages were checked, which checks ran and whether they finished. A single-file fast check validates local syntax while leaving type checking open.
2. **Does the implementation keep its contract and effect boundary?** Exercise construction, transitions, direct and transitive effect boundaries, and failure returns. Include boundary cases and reproducible counterexamples.
3. **Would the tests detect a broken implementation?** Run regression tests against the prior implementation, then against the change. Compile disjoint Mutant Schemata batches (on real multi-dependency workspaces and cross-platform hosts) and execute staged test binaries directly. Record compile failures, timeouts, and equivalent mutants separately from test kills.

A repair packet has a target budget of 160 model tokens. Spend it on the error identity, locations, obligation, and next action. For E0502, show where the borrow opens, the conflicting mutation, and where the borrow is consumed. For an API mismatch, include a signature only when its resolved source is known. Preserve access to full compiler output.

## Six invariants for fplint

| Invariant | Falsifying test |
| --- | --- |
| 1. Incomplete requested coverage implies exit 2, including mixed findings plus tool failure. | Emit a warning, then fail the Cargo build script. Request a missing file. |
| 2. Every analysis and diff uses the same declared scope. | Select one of two packages, then change a test in its sibling. |
| 3. Every valid UTF-8 prefix terminates without a panic. An unterminated literal carries an open obligation or a non-clean verdict. | Feed every character-boundary prefix of strings, comments and raw strings to the fast layer. |
| 4. A custom suppression needs a lexical comment, a matching rule, a reason and a covered location (including cross-file `pure-transitive-effect`). | Move the directive into a string or to an unrelated item. |
| 5. A stable finding survives line shifts, and results are deterministic for the same inputs and toolchain across Unix and Windows. | Insert a blank line, compare IDs, then rerun the identical snapshot. |
| 6. Compression preserves the primary cause and a location that can be checked against the source. | Compare compact and full diagnostics on cascades and a three-location borrow conflict. |

These are acceptance criteria. The executable corpus tests concrete counterexamples. The paired agent study measures whether meeting the criteria lowers token usage and backtrack depth on correct solutions.
