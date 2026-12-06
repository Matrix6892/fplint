# Working on fplint

1. Run `fplint map src` to locate the affected modules.
2. Use `fplint graph SYMBOL` for callers and effects, then `fplint context FILE:LINE` for the specific edit.
3. State the expected behavior and add a regression case when existing tests miss it.
4. Keep filesystem, process and environment access outside the pure domain modules.
5. After a Rust edit, run `fplint --no-clippy FILE`. Check findings and the reported partial coverage.
6. Run `fplint check` and `cargo test --locked` before handoff.
7. Run `fplint review HEAD` on the patch. Read the base SHA, test edits and counterfactual evidence.
8. For a bug fix that requires regression proof, use `fplint review HEAD --require-regression`.

Use `--format json` for machine-readable evidence. Report unresolved calls, inconclusive tests and any checks that could not finish.
