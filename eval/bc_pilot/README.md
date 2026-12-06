# Arm B vs Arm C Pilot Runner (Gvidon `schema: gvidon/1`)

This directory contains the Gvidon workflow protocol, pinned-tool wrapper, deterministic hidden adjudicator, 12-PR task suite, and Pilot Run 1 results implementing [docs/BENCHMARK_BC.md](../../docs/BENCHMARK_BC.md).

## Layout

- `protocol.yaml` — `schema: gvidon/1` DAG running `arm_b` (control) and `arm_c` (treatment with `fplint review HEAD`) in parallel inside isolated `--network=none` Podman containers on `deepseek-flash`, then feeding both captured diffs into `adjudicate`. (Replace `runtime:` and `bundle:` IDs with your workspace's built runtime and uploaded bundles when running on another Gvidon instance.)
- `tools/` — read-only `toolBundle` scripts (`fplint.py`, `init_repo.py`, `save_patch.py`) mounted at `/opt/gvidon/tools/fplint/`.
- `adjudicator/run.py` — standalone Python 3 program bundle that applies each arm's diff onto a fresh base repo, runs `cargo test --offline`, `fplint check --no-clippy`, `fplint review HEAD --format json`, and the hidden oracle suite (never exposed to either agent), emitting `out/adjudication.json`, `out/results.jsonl`, and `out/report.json`.
- `build_tasks.py` & `tasks.json` — 4 chains × 3 paired PRs (`12` PRs: `8` bug fixes + `4` benign controls) verified with `python3 eval/bc_pilot/build_tasks.py --verify`.
- `analyze.py` — computes separated metrics (`HDAR`, `PRAR`, `TTR`, `DHR`, benign completion, token/wall overhead, self-corrections) and applies the pre-registered three-way decision rule.
- `results.jsonl` & [`REPORT.md`](REPORT.md) — full 24-row Pilot Run 1 dataset and analysis (`verdict: insufficient_data` due to ceiling effect `0/12` Arm B defects; `+5.14%` median token overhead; `100%` benign completion).

## Reproduce Analysis Locally

```sh
python3 eval/bc_pilot/analyze.py eval/bc_pilot/results.jsonl
python3 eval/bc_pilot/build_tasks.py --verify
```

## Validate Protocol in Gvidon

```sh
gvidon doctor eval/bc_pilot/protocol.yaml
```
