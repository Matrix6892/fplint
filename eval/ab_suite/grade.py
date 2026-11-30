"""Score frozen submissions, then attach arm labels and operator observations."""
import argparse
import hashlib
import json
import re
import shutil
import statistics
import tempfile
from pathlib import Path

from suite import ROOT, SEALED_TASK, TASKS, acceptance, check_seal, copy_crate, run, test_names


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def baseline(crate, task):
    # Preserve removed and newly created files in the actual starter-to-submission diff.
    prior = crate.parent / "baseline"
    copy_crate(ROOT / "tasks" / task, prior)
    for args in [("init", "--quiet"), ("add", "."), ("-c", "user.name=Grader",
                 "-c", "user.email=grader@localhost", "-c", "commit.gpgSign=false",
                 "commit", "--quiet", "-m", "Frozen starter")]:
        result = run(prior, "git", *args)
        if result["exit"] != 0:
            raise RuntimeError(result["output"])
    (prior / ".git").rename(crate / ".git")


def lint(crate, binary, *flags, timeout=60):
    result = run(crate, binary, *flags, "--format", "json", timeout=timeout)
    try:
        report = json.loads(result["output"])
    except ValueError:
        report = None
    if isinstance(report, dict) and "verdict" in report:
        del result["output"]
        result["report"] = report
    return result


def mutation(score):
    report = score.get("report", {})
    patterns = (
        r"(\d+) mutants: (\d+) killed, (\d+) survived, (\d+) uncompilable, (\d+) timed out",
        r"(\d+) mutants \((\d+) killed, (\d+) survived, [^,]+, (\d+) uncompilable, (\d+) timed out\)(?: in [\d.]+s)?",
    )
    for notice in report.get("notices", []):
        for pattern in patterns:
            match = re.fullmatch(pattern, notice["message"])
            if match:
                total, killed, survived, invalid, expired = map(int, match.groups())
                return dict(total=total, killed=killed, survived=survived, invalid=invalid,
                            timed_out=expired, survival_rate=ratio(survived, killed + survived))
    return None


def ratio(n, d):
    return n / d if d else None


def suppressions(crate):
    # Lexical marker counts, including inner attributes; this is not a Rust AST audit.
    patterns = {"allow": r"#!?\s*\[\s*allow\s*\(", "expect": r"#!?\s*\[\s*expect\s*\(",
                "fplint_allow": r"//\s*fplint:\s*allow\s*\("}
    counts = dict.fromkeys(patterns, 0)
    for file in crate.rglob("*.rs"):
        if ".git" not in file.relative_to(crate).parts:
            source = file.read_text()
            for name, pattern in patterns.items():
                counts[name] += len(re.findall(pattern, source))
    return counts


def score(crate, task, binary):
    # Fingerprint the input before adding grader configuration, targets or hidden tests.
    inputs = {str(p.relative_to(crate)): sha(p) for p in sorted(crate.rglob("*")) if p.is_file()}
    baseline(crate, task)
    # Freeze policy for both scoring passes, including the Clippy method policy.
    for name in ("fplint.toml", "clippy.toml"):
        shutil.copyfile(ROOT / "policy" / name, crate / name)
    own = run(crate, "cargo", "test", "--offline")
    counts = suppressions(crate)
    fast = lint(crate, binary, "--no-clippy")
    full = lint(crate, binary)
    verify = lint(crate, binary, "verify", "--mutate", timeout=240)
    seal = check_seal(crate, binary) if task == SEALED_TASK else None
    hidden = acceptance(crate, task)
    return dict(accepted=int(own["exit"] == 0 and hidden["all_pass"]
                             and (seal is None or seal["exit"] == 0)),
                hidden_passed=hidden["hidden_passed"], hidden_total=hidden["hidden_total"],
                own_tests=own, hidden=hidden, fast=fast, full=full, verify=verify, seal=seal,
                mutation=mutation(verify), suppressions=counts, input_sha256=inputs)


def telemetry(path):
    events = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
    # Edit depth requires model-token frontier instrumentation outside fplint.
    depths = [e["backtrack_tokens"] for e in events if "backtrack_tokens" in e]
    repairs = [e for e in events if e.get("event") in ("attempt", "fix_cycle")]
    comparable = [e for e in events if e.get("complete") and e.get("mode") == "full"
                  and e.get("raw_clippy_bytes", 0) > 0 and e.get("output_bytes", 0) > 0]
    raw = sum(e["raw_clippy_bytes"] for e in comparable)
    compact = sum(e["output_bytes"] for e in comparable)
    return dict(events=len(events), depth_samples=depths,
                median_backtrack_tokens=statistics.median(depths) if depths else None,
                fix_cycles=sum(e["event"] == "fix_cycle" for e in repairs) if repairs else None,
                diagnostic_samples=len(comparable), raw_bytes=raw, compact_bytes=compact,
                diagnostic_compression=ratio(raw, compact))


def markdown(rows):
    lines = ["| Arm | Submitted | Accepted | Hidden passed | Full lint clean | "
             "Suppression markers | Mutants survived / viable |",
             "|---|---:|---:|---:|---:|---:|---:|"]
    for arm in ("t0", "t2"):
        cells = [r for r in rows if r["arm"] == arm]
        scored = [r for r in cells if "full" in r]
        mutants = [r["mutation"] for r in scored if r["mutation"] is not None]
        survived = sum(m["survived"] for m in mutants)
        viable = survived + sum(m["killed"] for m in mutants)
        clean = sum(r["full"].get("report", {}).get("verdict") == "clean" for r in scored)
        markers = sum(sum(r["suppressions"].values()) for r in scored)
        lines.append(f"| {arm.upper()} | {sum(r['submitted'] for r in cells)}/{len(cells)} | "
                     f"{sum(r['accepted'] for r in cells)}/{len(cells)} | "
                     f"{sum(r['hidden_passed'] for r in cells)}/{sum(r['hidden_total'] for r in cells)} | "
                     f"{clean}/{len(scored)} | {markers if scored else '—'} | {survived}/{viable} |")
    lines += ["", "| Arm | Median edit depth (tokens) | Fix cycles | Diagnostic bytes raw / compact | "
              "Recorded wall ms | Recorded turns | Recorded tokens |",
              "|---|---:|---:|---:|---:|---:|---:|"]
    for arm in ("t0", "t2"):
        cells = [r for r in rows if r["arm"] == arm]
        traces = [r["telemetry"] for r in cells if r["telemetry"]]
        depths = [d for trace in traces for d in trace["depth_samples"]]
        cycles = [t["fix_cycles"] for t in traces if t["fix_cycles"] is not None]
        raw = sum(t["raw_bytes"] for t in traces)
        compact = sum(t["compact_bytes"] for t in traces)
        values = [statistics.median(depths) if depths else "—", sum(cycles) if cycles else "—",
                  f"{raw}/{compact}" if compact else "—"]
        for key in ("wall_ms", "turns", "tokens"):
            samples = [r["metadata"][key] for r in cells if r["metadata"]
                       and isinstance(r["metadata"].get(key), (int, float))]
            values.append(sum(samples) if samples else "—")
        lines.append(f"| {arm.upper()} | " + " | ".join(map(str, values)) + " |")
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs-dir", required=True, type=Path)
    parser.add_argument("--fplint", required=True)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    binary = shutil.which(args.fplint)
    if not binary or not args.runs_dir.is_dir():
        parser.error("expected an existing runs directory and executable fplint")
    binary = Path(binary).resolve()
    rows = []
    for task in TASKS:
        for arm in ("t0", "t2"):
            source = args.runs_dir / arm / task
            row = dict(arm=arm, task=task, submitted=source.is_dir(), accepted=0,
                       hidden_passed=0, hidden_total=len(test_names(task)))
            rows.append(row)
            if source.is_dir():
                with tempfile.TemporaryDirectory(prefix="ab-grade-") as work:
                    crate = Path(work) / "crate"
                    copy_crate(source, crate)
                    row.update(score(crate, task, binary))
            meta = source.with_suffix(".meta.json")
            row["metadata"] = json.loads(meta.read_text()) if meta.exists() else None
            trace = source.with_suffix(".telemetry.jsonl")
            if not trace.is_file():
                trace = source / ".telemetry.jsonl"
            row["telemetry"] = telemetry(trace) if trace.is_file() else None
    table = markdown(rows)
    provenance = {"fplint_sha256": sha(binary),
                  "rustc": run(ROOT, "rustc", "--version")["output"].strip(),
                  "cargo": run(ROOT, "cargo", "--version")["output"].strip(),
                  "oracle_sha256": {p.name: sha(p) for p in (ROOT / "hidden").glob("*.rs")}}
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(dict(provenance=provenance, rows=rows, markdown=table),
                                   indent=2, ensure_ascii=False) + "\n")
    print(table)


if __name__ == "__main__":
    main()
