# Arm B vs Arm C Pilot Runner (Gvidon `schema: gvidon/1`)

This directory contains the Gvidon workflow protocol and deterministic hidden adjudicator implementing [docs/BENCHMARK_BC.md](../../docs/BENCHMARK_BC.md) against `fplint v0.8.0` (`49a73bc`).

## Layout

- `protocol.yaml` — `schema: gvidon/1` DAG running `arm_b` (control) and `arm_c` (treatment with `fplint review HEAD`) in parallel on isolated `--network=none` Podman workspaces using `deepseek-reasoner`, then feeding both captured patches into `adjudicate`.
- `adjudicator/run.py` — standalone Python 3 program bundle (`bundle: fplint-bc-adjudicator`) that applies each arm's diff onto a fresh base clone, runs `cargo test --locked --offline`, `fplint check`, `fplint review HEAD --format json`, and the hidden oracle patch (never exposed to either agent stage), emitting `out/adjudication.json` and `out/results.jsonl`.

## Validate & Stage in WSL2

1. Validate the protocol offline (no API key or daemon required):
   ```sh
   gvidon doctor eval/bc_pilot/protocol.yaml
   ```
2. Install the pinned `fplint v0.8.0` Linux binary into `localhost/gvidon-runtime-test:1.0` (or mount it via `FPLINT_BIN`).
3. Stage `eval/bc_pilot/adjudicator/` as program bundle `fplint-bc-adjudicator` (`$GVIDON_PROGRAM_ROOT/<workspace>/fplint-bc-adjudicator`).
4. Launch paired missions across the 4 Stage-1 pilot chains (`24` PRs total; each mission runs both `arm_b` and `arm_c` in parallel) and concatenate every mission's `out/results.jsonl` into `eval/bc_pilot/results.jsonl`.
