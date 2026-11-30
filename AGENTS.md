# Autoregressive-Native Rust

Aim for zero backtrack. Each edit should discharge one visible obligation.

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
- P3. Encode states in enums. Route construction through the invariant.
- P4. Use checked conversions at numeric boundaries.
- P5. Name the owner of the invariant. Local borrowed views are fine.
  Make ownership explicit at boundaries and justify copies by their lifetime.
- P6. Pass data, time and configuration into pure domain functions.
- P7. Give each stage a contract small enough to verify locally.

## Verification

After each Rust edit run `fplint --no-clippy <file>`.
For a justified lint exception use `#[expect(lint, reason = "…")]`.
For a custom rule use `// fplint: allow(rule): concrete reason`.
Before handoff run `fplint`, `fplint verify` and `cargo test`.
Use `fplint seal --check` for signature drift and `fplint obligations` for open bodies.
Report changed requirements, verification evidence and remaining uncertainty.
