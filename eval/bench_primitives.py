"""Measure map and mutation time on the existing correctness fixtures.

Run with python eval/bench_primitives.py. Pass --enforce on a pinned worker
to apply the historical latency targets. Functional failures always fail.
"""
import argparse
import os
from pathlib import Path
import re
import subprocess


def sample(suite, case):
    run = subprocess.run(
        ["cargo", "test", "--locked", "--offline", "--test", suite, case,
         "--", "--exact", "--nocapture"],
        cwd=Path(__file__).resolve().parents[1], stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, text=True, errors="replace",
    )
    if run.returncode:
        raise SystemExit(run.stdout)
    return run.stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--enforce", action="store_true")
    args = parser.parse_args()
    mapping = sample("context_oracle", "release_map_compresses_src")
    mutations = sample("verify_counterfactual", "schema_performance_and_unchanged_workspace")
    observations = [
        ("map", mapping, r"map_ms=([\d.]+)", 50.0, "ms"),
        ("8 mutants", mutations, r"\b8 mutants in ([\d.]+)s", 4.0 if os.name == "nt" else 2.0, "s"),
        ("24 mutants", mutations, r"\b24 mutants in ([\d.]+)s", 5.0 if os.name == "nt" else 2.5, "s"),
    ]
    failed = False
    for label, output, pattern, limit, unit in observations:
        match = re.search(pattern, output)
        if match is None:
            raise SystemExit(f"Missing measurement for {label}\n{output}")
        elapsed = float(match[1])
        print(f"{label}: {elapsed:g} {unit} (target {limit:g} {unit})")
        failed |= elapsed > limit
    return int(args.enforce and failed)


if __name__ == "__main__":
    raise SystemExit(main())
