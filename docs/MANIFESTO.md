# Autoregressive-Native Rust

**A finished step should stay finished.** Rust can tell a generator that its last token invalidated a borrow opened twenty lines earlier. The cost is the accepted prefix it must now revisit. Measure that distance. A shorter lint report earns its place when it helps close the obligation on the next edit.

A contract seals the inputs, outputs, ownership on success and failure, permitted effects, and observable postcondition. A body starts as an explicit obligation. A passing boundary test closes it. When evidence invalidates a sealed signature, record a `reopen` with the failed assumption, affected callers and new test. Here `reopen` is an entry in the work record.

**Backtrack Depth** counts accepted tokens between the earliest forced edit and the former generation frontier. Aim for zero. Track reopened public contracts, allocations and hidden-test failures alongside depth. Copying a buffer to quiet a borrow error can lower depth at the expense of the caller.

## Three questions for the Verification Oracle

1. **Is the program valid in the requested scope?** Record which files and Cargo packages were checked, which checks ran and whether they finished. A single-file fast check can validate local syntax and still leave type checking open.
2. **Does the implementation keep its contract?** Exercise construction, transitions, effect boundaries and failure returns. Include hidden boundary cases and a reproducible counterexample when a property fails.
3. **Would the tests detect a broken implementation?** Run a regression test against the prior implementation, then against the change. Introduce a behavior-changing mutant in the repaired branch. Record compile failures, timeouts and equivalent mutants separately from test kills.

A repair packet has a target budget of 160 model tokens. Spend it on the error identity, locations, obligation and a next action. For E0502, show where the borrow opens, the conflicting mutation, and where the borrow is consumed. Ask whether the consumer needs the original or updated value. For an API mismatch, include a signature only when its resolved source is known. Preserve access to full compiler output.

## Six invariants for fplint

| Invariant | Falsifying test |
| --- | --- |
| 1. Incomplete requested coverage implies exit 2, including mixed findings plus tool failure. | Emit a warning, then fail the Cargo build script. Request a missing file. |
| 2. Every analysis and diff uses the same declared scope. | Select one of two packages, then change a test in its sibling. |
| 3. Every valid UTF-8 prefix terminates without a panic. An unterminated literal carries an open obligation or a non-clean verdict. | Feed every character-boundary prefix of strings, comments and raw strings to the fast layer. |
| 4. A custom suppression needs a lexical comment, a matching rule, a reason and a covered location. | Move the directive into a string or to an unrelated item. |
| 5. A stable finding survives line shifts, and results are deterministic for the same inputs and toolchain. | Insert a blank line, compare IDs, then rerun the identical snapshot. |
| 6. Compression preserves the primary cause and a location that can be checked against the source. | Compare compact and full diagnostics on cascades and a three-location borrow conflict. |

These are acceptance criteria. The executable corpus tests concrete counterexamples. The paired agent study measures whether meeting the criteria changes the cost of a correct solution.
