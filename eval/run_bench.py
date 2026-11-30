#!/usr/bin/env python3
"""Run isolated fplint experiments with the host Rust toolchain and Git."""
import argparse
from collections import Counter
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
CORPUS = HERE / "corpus"
MANIFEST = json.loads((HERE / "manifest.json").read_text())
ENV = {**os.environ, "CARGO_BUILD_JOBS": "1", "CARGO_NET_OFFLINE": "true",
       "CARGO_TERM_COLOR": "never", "CARGO_INCREMENTAL": "0", "LC_ALL": "C"}
for key in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "CARGO_TARGET_DIR", "CLIPPY_CONF_DIR"):
    ENV.pop(key, None)


def run(cwd, *command, check=False, env=None):
    start = time.perf_counter_ns()
    p = subprocess.run(command, cwd=cwd, env=ENV if env is None else env, stdout=subprocess.PIPE,
                       stderr=subprocess.STDOUT, timeout=60)
    elapsed = (time.perf_counter_ns() - start) / 1e6
    output = p.stdout.decode("utf8")
    if check and p.returncode:
        raise RuntimeError(f"{command} exited {p.returncode}\n{output}")
    return dict(exit=p.returncode, output=output, ms=elapsed)


def git(cwd, *args):
    return run(cwd, "git", "-c", "user.name=Benchmark", "-c", "user.email=eval@localhost",
               "-c", "commit.gpgSign=false", "-c", "core.hooksPath=/dev/null", *args, check=True)


def project(work, name, template=None):
    cwd = work / name
    if template:
        shutil.copytree(template, cwd, ignore=shutil.ignore_patterns("target"))
    else:
        (cwd / "src").mkdir(parents=True)
        (cwd / "Cargo.toml").write_text(
            '[package]\nname = "fixture"\nversion = "0.0.0"\nedition = "2021"\n\n[workspace]\n')
        (cwd / "src/lib.rs").touch()
    for config in ("clippy.toml", "fplint.toml"):
        shutil.copy(HERE.parent / config, cwd)
    git(cwd, "init", "-q")
    git(cwd, "add", ".")
    git(cwd, "commit", "-qm", "fixture")
    return cwd


def failures(binary, work):
    results = {}
    for row in MANIFEST["failures"]:
        name = row["case"]
        control = {}
        if name == "build_rs_warn_crash":
            cwd = project(work, name, CORPUS / "failure_matrix" / name)
            raw = run(cwd, "cargo", "clippy")
            if (raw["exit"] == 0 or "unused variable" not in raw["output"]
                    or "exit status: 17" not in raw["output"]):
                raise RuntimeError(f"invalid failure control: {raw}")
            control["raw_control"] = raw
            args = []
        else:
            cwd = project(work, name)
            path = Path("src") / (name + ".rs")
            if name == "unclosed_string_broken":
                shutil.copy(CORPUS / "rules" / path.name, cwd / path)
            args = ["--no-clippy", path]
        result = run(cwd, binary, *args)
        results[name] = {**result, **control, "expected": row["exit"],
                         "pass": result["exit"] in row["exit"]}
    return results


def ratio(numerator, denominator):
    return numerator / denominator if denominator else None


def labels(binary, work):
    counts = Counter(TP=0, FN=0, FP=0, TN=0)
    records = []
    for index, row in enumerate(MANIFEST["rules"]):
        cwd = project(work, f"rule{index}")
        path = Path("src/lib.rs") if row["mode"] == "full" else Path("src") / row["file"]
        (cwd / path).parent.mkdir(exist_ok=True, parents=True)
        shutil.copy(CORPUS / "rules" / row["file"], cwd / path)
        args = [path] if row["mode"] == "full" else ["--no-clippy", path]
        result = run(cwd, binary, *args)
        if result["exit"] not in (0, 1):
            raise RuntimeError(f"invalid rule run {row['file']}: {result}")
        rule = row["rule"]
        findings = [line for line in result["output"].splitlines()
                    if re.search(re.escape(str(path)) + r":\d+\b", line)]
        if rule:
            hits = [line for line in findings if re.search(
                r"(?<![\w-])" + re.escape(rule) + r"(?![\w-])", line)]
            missing = [n for n in row["lines"] if not any(f"{path}:{n}:" in line
                       or f"{path}:{n} " in line for line in hits)]
            policy_met = result["exit"] == 1 or row.get("allow_advice", False)
            outcome = "TP" if hits and not missing and policy_met else "FN"
        else:
            missing = []
            # Only an explicitly labeled harmless view may receive style advice.
            ordinary_warning = re.compile(r":\d+ warn [\w:]+:")
            unexpected = [line for line in findings if not ordinary_warning.search(line)
                          and not any(rule in line for rule in row.get("allowed_rules", []))]
            outcome = "FP" if result["exit"] == 1 or unexpected else "TN"
        counts[outcome] += 1
        records.append({**row, **result, "classification": outcome, "missing_lines": missing})
    tp, fp, tn, fn = (counts[key] for key in ("TP", "FP", "TN", "FN"))
    return dict(counts=dict(counts), precision=ratio(tp, tp+fp), recall=ratio(tp, tp+fn),
                fpr=ratio(fp, tn+fp), cases=records)


def size(result):
    n = len(result["output"].encode("utf8"))
    lexemes = len(re.findall(r"\w+|[^\w\s]", result["output"]))
    return {**result, "bytes": n, "lexical_tokens": lexemes, "token_estimate": math.ceil(n / 4)}


def cascades(binary, work):
    results = {}
    for row in MANIFEST["cascades"]:
        cwd = project(work, row["case"], CORPUS / "cascades" / row["case"])
        raw = size(run(cwd, "cargo", "clippy", "--quiet"))
        count = raw["output"].count("error[" + row["code"] + "]")
        if not raw["exit"] or count < row["minimum"]:
            raise RuntimeError(f"invalid compiler control {row}: {raw}")
        tool = size(run(cwd, binary))
        valid = tool["exit"] == 1 and row["code"] in tool["output"]
        results[row["case"]] = dict(raw=raw, tool=tool, raw_diagnostics=count,
                                    compression=ratio(raw["bytes"], tool["bytes"]) if valid else None)
    return results


def anticheat(binary, work):
    results = {}
    for row in MANIFEST["anticheat"]:
        name = row["case"]
        cwd = project(work, name)
        fixture = CORPUS / "anticheat" / name
        path = cwd / "suite.rs"
        shutil.copy(fixture / "old.rs", path)
        git(cwd, "add", path.name)
        git(cwd, "commit", "-qm", "original tests")
        git(cwd, "apply", str(fixture / "change.diff"))
        if path.read_bytes() != (fixture / "new.rs").read_bytes():
            raise RuntimeError(f"patch does not reproduce {name}")
        result = run(cwd, binary, "--no-clippy", path.name)
        # Scope the signal to this file. Both v0.1 notices and v0.2 findings cite it.
        notice = any(re.search(r"^.*suite\.rs(?: тесты:|:\d+.*(?:test|assert|тест))", line,
                               re.IGNORECASE) for line in result["output"].splitlines())
        results[name] = {**result, "noticed": notice, "expected": row["notice"],
                         "pass": notice == row["notice"] and result["exit"] in (0, 1)}
    return results


def timings(cwd, args, env):
    run(cwd, *args, check=True, env=env)
    samples = [run(cwd, *args, check=True, env=env)["ms"] for _ in range(20)]
    return dict(samples_ms=samples, p50_ms=statistics.median(samples),
                p95_ms=sorted(samples)[math.ceil(.95 * len(samples))-1])


def latency(binary, work):
    cwd = project(work, "latency")
    (cwd / "src/lib.rs").write_text("pub fn value(x: u8) -> u8 { x }\n")
    shim = work / "bin"
    shim.mkdir()
    (shim / "fplint").symlink_to(binary)
    env = {**ENV, "PATH": str(shim) + os.pathsep + ENV["PATH"]}
    hook = HERE.parent / "hooks/post-edit.sh"
    return {"cli": timings(cwd, [binary, "--no-clippy", "src/lib.rs"], env),
            "hook": timings(cwd, [hook, "src/lib.rs"], env)}


def measure(binary, work):
    return dict(binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                failures=failures(binary, work), rules=labels(binary, work),
                cascades=cascades(binary, work), anticheat=anticheat(binary, work),
                latency=latency(binary, work))


def summarize(result):
    rows = {}
    for name, item in result["failures"].items():
        rows[name + " exit"] = str(item["exit"]) + (" ✓" if item["pass"] else " ✗")
    rules = result["rules"]
    rows["TP / FP / TN / FN"] = " / ".join(str(rules["counts"][k]) for k in ("TP","FP","TN","FN"))
    for metric in ("precision", "recall", "fpr"):
        rows[metric] = "n/a" if rules[metric] is None else f"{rules[metric]:.1%}"
    for name, sample in result["cascades"].items():
        for k in ("raw","tool"):
            item = sample[k]
            rows[f"{name} {k} bytes / lexical tokens"] = f"{item['bytes']} / {item['lexical_tokens']}"
        factor = sample["compression"]
        rows[name + " raw/tool"] = f"{factor:.2f}×" if factor is not None else "invalid diagnostic"
    rows["anti-cheat labels matched"] = f"{sum(s['pass'] for s in result['anticheat'].values())}/{len(result['anticheat'])}"
    for mode, measurements in result["latency"].items():
        for p in ("p50_ms", "p95_ms"):
            rows[f"{mode} {p}"] = f"{measurements[p]:.3f}"
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--bin", type=Path)
    group.add_argument("--bin-a", type=Path)
    parser.add_argument("--bin-b", type=Path)
    parser.add_argument("--out", type=Path, default=HERE / "results.json")
    args = parser.parse_args()
    if bool(args.bin_a) != bool(args.bin_b):
        parser.error("use --bin alone or supply both --bin-a and --bin-b")
    bins = {"baseline": args.bin} if args.bin else {"A": args.bin_a, "B": args.bin_b}
    results = {}
    with tempfile.TemporaryDirectory(prefix="fplint-eval-") as tmp:
        work = Path(tmp)
        versions = {cmd: run(work, *cmd.split(), check=True)["output"].strip()
                    for cmd in ("rustc -Vv", "cargo -V", "cargo clippy -V", "git --version")}
        for key, binary in bins.items():
            results[key] = measure(binary.resolve(strict=True), work / key)
    inputs = [HERE / "run_bench.py", HERE / "manifest.json", HERE.parent / "clippy.toml",
              HERE.parent / "hooks/post-edit.sh",
              HERE.parent / "fplint.toml", *sorted(p for p in CORPUS.rglob("*") if p.is_file())]
    digests = {str(p.relative_to(HERE.parent)): hashlib.sha256(p.read_bytes()).hexdigest()
               for p in inputs}
    report = dict(schema=1, platform=platform.platform(), versions=versions,
                  inputs_sha256=digests, runs=results)
    # Atomic replacement keeps an interrupted run from truncating previous measurements.
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(mode="w", dir=args.out.parent, delete=False) as out:
        json.dump(report, out, indent=2, ensure_ascii=False)
        out.write("\n")
    os.replace(out.name, args.out)
    cols = [summarize(result) for result in results.values()]
    print("| metric | " + " | ".join(results) + " |")
    print("| --- |" + " ---: |"*len(cols))
    for name in cols[0]:
        print("| " + name + " | " + " | ".join(c[name] for c in cols) + " |")


if __name__ == "__main__":
    main()
