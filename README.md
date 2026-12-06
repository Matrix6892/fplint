# fplint 0.9.1

Would this regression test have caught the bug? Run `fplint review HEAD` in a Rust Git repository. It shows the changed functions, known callers, test edits, and what happens when the changed tests run against the base revision. No project configuration is required.

## Two green patches

A discount starts at 10 items. Both patches change `qty > 10` to `qty >= 10`. Patch A tests 12 items. Patch B tests 10. Both pass `cargo test` on the candidate.

From a clone of this repository, run the demo with Python 3, Cargo and Git:

```sh
python3 eval/demo/run.py
```

The script builds this checkout, creates a temporary repository and checks both patches against the same commit. On Windows, `py -3 eval/demo/run.py` runs the same script.

```text
Patch A | qty=12 | cargo test: passed | unchanged-behavior | 2/2 | --require-regression: exit 1
Patch B | qty=10 | cargo test: passed | confirmed-regression (assertion) | 2/2 | --require-regression: exit 0
  tests/boundary.rs:3:5  assert!(discount::eligible(10));
```

The old implementation accepted 12. Only the test at 10 fails on the base and passes on the candidate in both runs. Ordinary review exits 0 for either patch. Use `--require-regression` for fixes where CI should require that evidence.

## Review your own change

Install from this checkout with `cargo install --path . --locked`. Then run one of these commands in the repository you want to review:

```sh
fplint review HEAD                              # working tree against HEAD
fplint review HEAD --staged                     # index against HEAD
fplint review main..fix                         # two committed revisions
fplint review --merge-base main --format json   # branch CI, from the common ancestor
```

Review records the base SHA and overlays the candidate's test code and declared test inputs onto that revision. If a fixture lives outside the test tree, declare it with `--test-input PATH`. The report lists what was overlaid. A confirmed result links a test to a difference between revisions. Use the reported assertion or production panic location to inspect the cause.

A test that passes on both snapshots yields `unchanged-behavior`, a normal result for a refactor. A base build failure or ambiguous fixture can yield `inconclusive`. Diverging observed results can yield `flaky`. Exit 0 means the review completed without a blocking finding, 1 means a policy or candidate failure, and 2 means review could not complete. Test-edit policies such as `--block-test-edit deleted` are optional.

## Explore the code

```sh
fplint map src
fplint graph SYMBOL --full
fplint context src/lib.rs:42
```

The graph indexes source-level calls. `NO-DETECTED-IO` describes the effects the graph could observe. `UNKNOWN` identifies an unresolved call, which can coexist with a known effect. Compact output folds low-signal unresolved names into a count. JSON retains the calls and their locations. A `[PURE-DIR heuristic]` label in the map describes directory policy.

## Optional project checks

```sh
rustup component add clippy
fplint init                       # install fplint.toml and clippy.toml
fplint init --boundaries          # also scaffold compiler-enforced pure-crate boundaries
fplint --no-clippy src/domain.rs   # fast source check; coverage is partial
fplint check                      # full check with Clippy
fplint doctor                     # inspect policy, [workspace.lints]/forbid boundaries, and toolchain
```

Pure-crate boundaries (`pure_crates` and optional `pure_crate_allowlist` in `fplint.toml`) audit transitive `cargo metadata` dependencies, `clippy.toml` disallowed items, and `#![forbid(...)]` / `[lints]` / `[workspace.lints]` enforcement, distinguishing `ambient-policy-checked` crates from `path-heuristic` setups.

To report long iterator chains, choose `--profile strict` or set `long-chain = "advice"` or `"error"` under `[rules]` in `fplint.toml`.

For teams tracking public signature drift, `fplint seal` records signatures and `fplint seal --check` checks them. `fplint obligations` finds unfinished bodies. For mutation evidence, run `fplint verify --counterfactual --mutate`. Measurements and reproduction commands are in [METRICS.md](docs/METRICS.md).

## License

Source-available under the [Quiet Latch Source-Available Non-Commercial License (No Code Reuse)](LICENSE). Free to read, compile, and run locally for non-commercial use. Code reuse and redistribution are prohibited. Commercial use requires a paid commercial license.
