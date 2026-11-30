# Transformer-Native Rust (`fplint` 0.7)

Aim for zero backtrack and low attention load. Each edit should discharge one visible obligation without dragging hidden cross-file effects into context.

## Recon before editing

1. Run `fplint map src` to orient across modules without reading whole files.
2. Run `fplint graph` (or `fplint graph SYMBOL`) to inspect callers, callees, effect boundaries (`PURE`, `EFFECT`, `TRANSITIVE`), and pure-core leaks before touching a signature.
3. Run `fplint context FILE:LINE` to pull a <= 200-token semantic packet containing the signature, seal state, effect trace, callers, callees, referenced types, covering tests, and open obligations.

## Seal the contract

1. Write the invariant, input/output types, error variants and owner.
2. Check external signatures in the repair packet or use `cargo metadata`
   to locate the resolved package and read the definition.
3. Seal the public signature. Use `todo!("obligation")` in each open body.
   Keep a checklist of those bodies and the test that closes each one.
4. Run the fast loop. Write a failing typical case and a boundary case.
5. Implement one body. Run its tests. Cross it off when they pass.
6. If evidence changes a sealed contract, record `reopen`, the reason,
   affected callers and tests. Recheck those callers before sealing again.

## Local decisions

- P1. Finish every open obligation before handoff.
- P2. Represent failure with a typed error and propagate it with `?`.
- P3. Encode states in enums. Route construction through fallible `TryFrom` invariants (checked across files).
- P4. Use checked conversions at lossy numeric boundaries (`TryFrom` / `From`).
- P5. Name the owner of shared state (`RefCell`/`Mutex`/`RwLock`). Local borrowed views are fine; keep ownership explicit at boundaries.
- P6. Pass data, time, and configuration into pure domain functions. Never hide shell I/O behind helper wrappers called from pure modules (`pure-transitive-effect`).
- P7. Give each stage a contract small enough to verify locally; split long iterator pipelines without forcing `for` loops on `Option`/`Result` combinators.

## Verification

After each Rust edit run `fplint --no-clippy <file>`.
For a justified lint exception use `#[expect(lint, reason = "…")]`.
For a custom rule use `// fplint: allow(rule): concrete reason`.
Before handoff run `fplint`, `fplint verify --counterfactual --mutate` and `cargo test`.
Use `fplint seal --check` for signature drift and `fplint obligations` for open bodies.
Report changed requirements, verification evidence and remaining uncertainty.
