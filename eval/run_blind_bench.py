#!/usr/bin/env python3
"""Score pinned holdout labels against explicitly selected fplint executables."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
CORPUS = HERE / "blind_corpus"


def classify(binary, root, case):
    path = Path("src/lib.rs") if case["mode"] == "clippy" else Path("src", case["file"])
    (root / path).parent.mkdir(exist_ok=True, parents=True)
    shutil.copyfile(CORPUS / case["file"], root / path)
    args = [] if case["mode"] == "clippy" else ["--no-clippy"]
    env = {**os.environ, "CARGO_NET_OFFLINE": "true", "CARGO_TARGET_DIR": str(root / "target")}
    p = subprocess.run([binary, *args, path], cwd=root, env=env, capture_output=True, text=True, timeout=90)
    if p.returncode not in (0, 1):
        raise RuntimeError(f"{binary} on {path} exited {p.returncode}\n{p.stdout}\n{p.stderr}")
    if case["rule"]:
        rule = re.escape(case["rule"].removeprefix("clippy::"))
        hits = [n for n in case["lines"] if re.search(
            rf"{re.escape(str(path))}:{n}\b[^\n]*?(?<![\w-]){rule}(?![\w-])", p.stdout)]
        label = "TP" if hits == case["lines"] and p.returncode == 1 else "FN"
    else:
        label = "FP" if p.returncode or re.search(rf"{re.escape(str(path))}:\d+\b", p.stdout) else "TN"
    return {"file": case["file"], "classification": label, "exit": p.returncode, "output": p.stdout}


def score(binary, cases):
    records = []
    for case in cases:
        with tempfile.TemporaryDirectory(prefix="fplint-holdout-") as tmp:
            root = Path(tmp)
            for config in ("clippy.toml", "fplint.toml"):
                shutil.copyfile(HERE.parent / config, root / config)
            (root / "src").mkdir()
            (root / "src/lib.rs").touch()
            (root / "Cargo.toml").write_text('[package]\nname="holdout"\nversion="0.0.0"\nedition="2021"\n')
            records.append(classify(binary, root, case))
    counts = Counter(TP=0, FP=0, FN=0, TN=0)
    counts.update(r["classification"] for r in records)
    tp, fp, fn, tn = (counts[k] for k in ("TP", "FP", "FN", "TN"))
    return {"counts": counts, "precision": tp/(tp+fp) if tp+fp else None,
            "recall": tp/(tp+fn), "FPR": fp/(fp+tn), "cases": records}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", metavar="NAME=PATH", action="append", default=[])
    for letter in "abc":
        parser.add_argument(f"--bin-{letter}", type=Path)
    parser.add_argument("--json", type=Path, help="write JSON to this file instead of stdout")
    args = parser.parse_args()
    bins = {n: p for n, p in zip(("v0.1", "v0.2", "v0.5"), (args.bin_a, args.bin_b, args.bin_c)) if p}
    for spec in args.bin:
        name, sep, path = spec.partition("=")
        if not sep or not path or not name or name in bins:
            parser.error(f"invalid or duplicate --bin {spec}")
        bins[name] = Path(path)
    if not bins:
        parser.error("supply a named binary or --bin-a/--bin-b/--bin-c")
    cases = json.loads((CORPUS / "manifest.json").read_text())
    results = {name: score(path.resolve(strict=True), cases) for name, path in bins.items()}
    print("| Binary | TP | FN | FP | TN | Precision | Recall | FPR |")
    print("|---|---:|---:|---:|---:|---:|---:|---:|")
    for name, result in results.items():
        values = [str(result["counts"][k]) for k in ("TP", "FN", "FP", "TN")]
        values += ["n/a" if result[k] is None else f"{result[k]:.1%}" for k in ("precision", "recall", "FPR")]
        print("|", " | ".join([name, *values]), "|")
    data = json.dumps(results, indent=2)
    if args.json:
        args.json.write_text(data + "\n")
    else:
        print(data)


if __name__ == "__main__":
    main()
