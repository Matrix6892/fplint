#!/usr/bin/env python3
"""Measure case-level signal and verdict changes under fplint v0.6 policy ablation."""

import argparse
from collections import Counter
from dataclasses import dataclass
import hashlib
import itertools
import json
from pathlib import Path
import shutil
import statistics
import tempfile
import time
import tomllib

from ab_suite.suite import ROOT as SUITE, TASKS, copy_reference, run
from run_bench import git

HERE = Path(__file__).resolve().parent
PIN = "6b648503c573d21c57e62c4046a4ae639cfa6d02"
DEFAULT_BIN = Path("/srv/agents/agent-home/.t3-vint/projects/fplint/target/release/fplint")
POLICY = SUITE / "policy" / "fplint.toml"
CLIPPY_POLICY = SUITE / "policy" / "clippy.toml"

# Canonical JSON finding IDs from src/domain/{rules,lints,metadata}.rs,
# src/contracts.rs, src/verification.rs and src/verify_runner.rs at PIN.
RULES = (
    "allow", "long-chain", "public-validated-field", "pure-crate-dependency", "pure-io",
    "reopen", "serde-bypass", "struct-lifetime", "unused-allow",
    "allow_attributes_without_reason", "as_conversions", "disallowed_methods",
    "disallowed_types", "expect_used", "fn_params_excessive_bools", "let_underscore_must_use",
    "needless_late_init", "panic", "struct_excessive_bools", "todo", "too_many_arguments",
    "too_many_lines", "unimplemented", "unsafe_code", "unwrap_used", "wildcard_enum_match_arm",
    "failed-to-fail-on-base", "survived-mutant", "syntax-error",
)
MANDATORY = {"failed-to-fail-on-base", "survived-mutant", "syntax-error"}
POLICIES = ("baseline", "off", "error", "advice")


@dataclass
class Case:
    name: str
    group: str
    crate: Path
    args: tuple
    rule: str | None = None
    file: str | None = None
    lines: tuple = ()
    allowed: tuple = ()
    config: dict | None = None


def fixture(crate, name, *, workspace=True):
    (crate / "src").mkdir(parents=True)
    manifest = f'[package]\nname = "{name}"\nversion = "0.0.0"\nedition = "2021"\n'
    (crate / "Cargo.toml").write_text(manifest + ("\n[workspace]\n" if workspace else ""))
    (crate / "src/lib.rs").touch()


def corpus_cases(work):
    dev = json.loads((HERE / "manifest.json").read_text())["rules"]
    blind = json.loads((HERE / "blind_corpus/manifest.json").read_text())
    if (len(dev), len(blind)) != (27, 16):
        raise RuntimeError("expected 27 development and 16 holdout labels")
    for group, rows, directory in (("dev", dev, HERE / "corpus/rules"),
                                   ("blind", blind, HERE / "blind_corpus")):
        for index, row in enumerate(rows):
            crate = work / f"{group}-{index}"
            fixture(crate, f"{group}_{index}")
            full = row["mode"] in ("full", "clippy")
            path = Path("src/lib.rs") if full else Path("src", row["file"])
            (crate / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(directory / row["file"], crate / path)
            rule = row["rule"].removeprefix("clippy::") if row["rule"] else None
            flags = () if full else ("--no-clippy",)
            yield Case(f"{group}/{row['file']}", group, crate, (*flags, str(path)), rule,
                       str(path), tuple(row["lines"]), tuple(row.get("allowed_rules", [])))


# Change one known site in a calibrated reference. Each replacement is exact so
# fixture drift fails the experiment instead of silently producing a clean case.
VARIANTS = (
    ("wildcard_enum_match_arm", "t7_serde_enum_roundtrip", "src/lib.rs",
     'Self::Running(Workers(count)) => format!(r#"{{"state":"running","workers":{count}}}"#),\n'
     '            Self::Done => r#"{"state":"done"}"#.into(),',
     '_ => r#"{"state":"queued"}"#.into(),'),
    ("reopen", "t9_sealed_api_refactor", "src/service.rs",
     "pub fn quote(", "pub fn quote_one("),
    ("unwrap_used", "t9_sealed_api_refactor", "src/service.rs",
     "price\n        .cents()\n        .checked_mul(quantity)\n        .ok_or(QuoteError::Overflow)",
     "Ok(price.cents().checked_mul(quantity).unwrap())"),
    ("disallowed_types", "t10_owned_ring_buffer", "src/lib.rs",
     "pub fn len(&self) -> usize {\n        self.len",
     "pub fn len(&self) -> usize {\n        std::cell::RefCell::new(0).into_inner()"),
    ("as_conversions", "t10_owned_ring_buffer", "src/lib.rs",
     "pub fn len(&self) -> usize {\n        self.len",
     "pub fn len(&self) -> usize {\n        (self.len != 0) as usize"),
    ("disallowed_methods", "t12_config_error_taxonomy", "src/lib.rs",
     """std::fs::read_to_string(path).map_err(|error| {
        let kind = error.kind();
        if kind == ErrorKind::NotFound {
            Error::Missing
        } else {
            Error::Io(kind)
        }
    })?""",
     "std::fs::read_to_string(path).unwrap_or_default()"),
)


def defect_cases(work):
    for rule, task, path, before, after in VARIANTS:
        crate = work / f"defect-{rule}"
        copy_reference(task, crate)
        source = crate / path
        content = source.read_text()
        if content.count(before) != 1:
            raise RuntimeError(f"variant anchor changed: {rule} in {task}/{path}")
        source.write_text(content.replace(before, after))
        # Some mutations span lines. Attribute only findings within the changed block.
        first = content[:content.index(before)].count("\n") + 1
        # A removed signature is reported at its frozen baseline location.
        lines = () if rule == "reopen" else tuple(range(first, first + after.count("\n") + 1))
        yield Case(f"defect/{task}/{rule}", "defect", crate, ("src",), rule, path, lines)

    crate = work / "defect-dependency"
    fixture(crate, "isolated_domain")
    fixture(crate / "forbidden", "reqwest", workspace=False)
    with (crate / "Cargo.toml").open("a") as file:
        file.write('\n[dependencies]\nreqwest = { path = "forbidden" }\n')
    yield Case("defect/pure-crate-dependency", "defect", crate, (),
               "pure-crate-dependency", config={"pure_crates": ["isolated_domain"]})

    crate = work / "defect-syntax"
    fixture(crate, "broken_syntax")
    shutil.copyfile(HERE / "corpus/rules/unclosed_string_broken.rs", crate / "src/lib.rs")
    yield Case("defect/syntax-error", "defect", crate, ("--no-clippy", "src/lib.rs"),
               "syntax-error")

    for rule in ("failed-to-fail-on-base", "survived-mutant"):
        crate = work / f"defect-{rule}"
        fixture(crate, rule.replace("-", "_"))
        git(crate, "init", "-q")
        source = crate / "src/lib.rs"
        source.write_text("pub fn discount(n: u32) -> bool { n > 10 }\n")
        git(crate, "add", ".")
        git(crate, "commit", "-qm", "Fixture baseline")
        source.write_text(
            "pub fn discount(n: u32) -> bool { n >= 10 }\n"
            "#[test]\nfn interior() { assert!(discount(11)); }\n")
        mode = "--counterfactual" if rule == "failed-to-fail-on-base" else "--mutate"
        yield Case(f"defect/{rule}", "defect", crate, ("verify", mode, "--jobs", "2"), rule)


def configure(case, policy, rule=None, level=None):
    config = {**policy, **(case.config or {})}
    settings = dict(config.pop("rules"))
    if rule is not None:
        settings[rule] = level
    text = [f"{key} = {json.dumps(value)}" for key, value in config.items()]
    text += ["", "[rules]"]
    text += [f"{json.dumps(key)} = {json.dumps(value)}" for key, value in sorted(settings.items())]
    document = "\n".join(text) + "\n"
    tomllib.loads(document)
    (case.crate / "fplint.toml").write_text(document)


def measure(binary, case):
    start = time.perf_counter_ns()
    # References and their variants share package names and lockfiles. Give
    # each case its own target so Cargo cannot replay the other case's lint.
    target = case.crate.parent / "target" / case.crate.name
    result = run(case.crate, binary, *case.args, "--format", "json", target_dir=target)
    elapsed = (time.perf_counter_ns() - start) / 1e6
    if result["exit"] not in (0, 1):
        raise RuntimeError(f"{case.name}: {result}")
    report = json.loads(result["output"])
    if report["schema_version"] != 2 or report["verdict"] != (
        "violations" if result["exit"] else "clean"
    ):
        raise RuntimeError(f"unexpected JSON verdict for {case.name}: {report}")
    if report["error_count"] or report["tool_problems"]:
        raise RuntimeError(f"unexpected compiler or tool failure for {case.name}: {report}")
    findings = report["findings"]
    unknown = {finding["rule"] for finding in findings} - set(RULES)
    if unknown:
        raise RuntimeError(f"{case.name}: unregistered rule IDs {sorted(unknown)}")
    return dict(exit=result["exit"], ms=elapsed, findings=findings)


def signature(findings):
    return Counter((row["file"], row["line"], row["col"], row["rule"],
                    row["stable_id"], row["severity"]) for row in findings)


def check_toggle(case, baseline, observed, rule, level):
    effective = None if rule in MANDATORY else level
    expected = [
        dict(finding, severity=effective) if effective in ("error", "advice")
        and finding["rule"] == rule else finding
        for finding in baseline["findings"]
        if effective != "off" or finding["rule"] != rule
    ]
    if signature(expected) != signature(observed["findings"]):
        raise RuntimeError(f"{case.name}: unexpected changes under {rule}={level}")


def hits(case, observation, rule):
    return [
        finding for finding in observation["findings"]
        if finding["rule"] == rule and (case.file is None or finding["file"] == case.file)
    ]


def labeled_hit(case, observation, rule):
    found = hits(case, observation, rule)
    if not case.lines:
        return bool(found)
    lines = {row["line"] for row in found}
    if case.group == "defect":
        return bool(lines.intersection(case.lines))
    return set(case.lines) <= lines


def ratio(num, den):
    return num / den if den else None


NON_CLIPPY_RULES = {
    "pure-io", "serde-bypass", "public-validated-field", "struct-lifetime",
    "long-chain", "allow", "unused-allow", "syntax-error",
    "pure-crate-dependency", "reopen", "failed-to-fail-on-base", "survived-mutant",
}


def summarize(rule, trials):
    needs_clippy = rule not in NON_CLIPPY_RULES
    positives = [(case, results) for case, results in trials
                 if case.group in ("dev", "blind") and case.rule == rule]
    benign = [(case, results) for case, results in trials
              if case.group in ("dev", "blind") and case.rule is None and rule not in case.allowed
              and (not needs_clippy or "--no-clippy" not in case.args)]
    refs = [(case, results) for case, results in trials if case.group == "reference"]
    defects = [(case, results) for case, results in trials if case.group == "defect" and case.rule == rule]
    modes = {}
    for mode in POLICIES:
        tp = [case.name for case, rows in positives if labeled_hit(case, rows[mode], rule)]
        fp = [case.name for case, rows in benign if hits(case, rows[mode], rule)]
        friction = [case.name for case, rows in refs if hits(case, rows[mode], rule)]
        detected = [case.name for case, rows in defects if labeled_hit(case, rows[mode], rule)]
        modes[mode] = dict(tp=tp, fp=fp, ref_friction=friction, defects_detected=detected,
                           precision=ratio(len(tp), len(tp) + len(fp)),
                           recall=ratio(len(tp), len(positives)), fpr=ratio(len(fp), len(benign)))
    baseline, off, error, advice = (modes[key] for key in POLICIES)
    corpus_lost = sorted(set(baseline["tp"]) - set(off["tp"]))
    defects_lost = sorted(set(baseline["defects_detected"]) - set(off["defects_detected"]))
    uniquely_blocked = [case.name for case, rows in positives + defects
                        if labeled_hit(case, rows["error"], rule)
                        and rows["error"]["exit"] == 1 and rows["advice"]["exit"] == 0]
    adverse = [case.name for case, rows in benign + refs
               if hits(case, rows["error"], rule)
               and rows["error"]["exit"] == 1 and rows["advice"]["exit"] == 0]
    has_controls = bool(positives or defects)
    known_signal = bool(error["tp"] or error["defects_detected"])
    if not has_controls:
        if error["fp"] or error["ref_friction"] or baseline["ref_friction"]:
            verdict = "PRUNE_CANDIDATE"
            reason = "Measured clean-case friction with zero positive controls in this sample"
        else:
            verdict = "UNTESTED"
            reason = "No positive control cases in this sample"
    elif not known_signal:
        verdict = "PRUNE_CANDIDATE"
        reason = "Positive controls exist, but rule produced zero detections"
    elif rule in MANDATORY:
        verdict = "KEEP_ERROR"
        reason = "Protected gate fired on its positive control; policy toggles are ignored"
    elif uniquely_blocked and not (error["fp"] or error["ref_friction"]):
        verdict = "KEEP_ERROR"
        reason = "Adds a unique block on a labeled defect without measured clean-case friction"
    else:
        verdict = "KEEP_ADVICE"
        reason = "Detected a labeled defect with clean-case friction or no unique block"
    deltas = [rows["baseline"]["ms"] - rows["off"]["ms"] for _, rows in trials]
    return dict(
        rule=rule, configurable=rule not in MANDATORY, cases=len(trials),
        corpus_positive_cases=len(positives), corpus_benign_cases=len(benign),
        defect_positive_cases=len(defects), metrics=modes,
        corpus_tp_lost_when_off=len(corpus_lost), corpus_tp_lost_cases=corpus_lost,
        corpus_fp_on_benign=len(baseline["fp"]), ref_friction=len(baseline["ref_friction"]),
        marginal_defect_lift=len(defects_lost), marginal_defect_cases=defects_lost,
        unique_error_blocks=uniquely_blocked, clean_error_blocks=adverse,
        latency_ms_delta=round(statistics.median(deltas), 3),
        evidence_source="corpus" if positives else "defect_control" if defects else "unlabeled",
        verdict=verdict, verdict_reason=reason,
    )


def evaluate(binary, work):
    policy = tomllib.loads(POLICY.read_text())
    cases = list(corpus_cases(work))
    for task in TASKS:
        crate = work / f"ref-{task}"
        copy_reference(task, crate)
        cases.append(Case(f"reference/{task}", "reference", crate, ("src",)))
    cases.extend(defect_cases(work))
    for case in cases:
        shutil.copyfile(CLIPPY_POLICY, case.crate / "clippy.toml")
    # Warm Cargo and fplint caches before measuring. Rotate through all
    # treatment orders to vary which mode runs first.
    orders = list(itertools.permutations(POLICIES))
    for case in cases:
        configure(case, policy)
        observed = measure(binary, case)
        if case.group == "defect" and not labeled_hit(case, observed, case.rule):
            raise RuntimeError(f"defect control missed: {case.name}: {observed}")
    summaries = []
    for index, rule in enumerate(RULES):
        trials = []
        for offset, case in enumerate(cases):
            results = {}
            for mode in orders[(offset + index) % len(orders)]:
                configure(case, policy, rule if mode != "baseline" else None, mode)
                results[mode] = measure(binary, case)
            for level in POLICIES[1:]:
                check_toggle(case, results["baseline"], results[level], rule, level)
            trials.append((case, results))
        summaries.append(summarize(rule, trials))
        print(f"Measured {index + 1}/{len(RULES)} rules ({rule})", flush=True)
    counts = dict(Counter(case.group for case in cases))
    return counts, sorted(summaries, key=lambda row: (
        -row["corpus_tp_lost_when_off"], -row["marginal_defect_lift"],
        row["corpus_fp_on_benign"], row["ref_friction"], row["rule"],
    ))


def markdown(rows):
    lines = [
        "| Rule | Corpus TP lost off | Benign corpus FP | Reference friction | Defects lost off | "
        "Median baseline − off ms | Rule Survival Verdict |",
        "|---|---:|---:|---:|---:|---:|---|",
    ]
    for row in rows:
        lines.append(f"| `{row['rule']}` | {row['corpus_tp_lost_when_off']} | "
                     f"{row['corpus_fp_on_benign']} | {row['ref_friction']} | "
                     f"{row['marginal_defect_lift']} | {row['latency_ms_delta']:+.3f} | "
                     f"{row['verdict']} |")
    return "\n".join(lines)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def input_digests():
    fixed = (Path(__file__), HERE / "run_bench.py", SUITE / "suite.py", POLICY, CLIPPY_POLICY,
             HERE / "manifest.json")
    directories = (HERE / "corpus/rules", HERE / "blind_corpus",
                   SUITE / "tasks", SUITE / "reference")
    files = [*fixed, *(path for directory in directories for path in directory.rglob("*")
                       if path.is_file() and "target" not in path.relative_to(directory).parts)]
    return {str(path.resolve().relative_to(HERE)): sha(path) for path in sorted(files)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, default=DEFAULT_BIN)
    parser.add_argument("--out", type=Path, default=HERE / "ablation-v0.6.json")
    args = parser.parse_args()
    binary = args.bin.resolve(strict=True)
    digest = sha(binary)
    inputs = input_digests()
    with tempfile.TemporaryDirectory(prefix="fplint-ablation-") as scratch:
        work = Path(scratch)
        toolchain = {tool: run(work, *tool.split())["output"].strip()
                     for tool in ("rustc --version", "cargo --version", "cargo clippy --version")}
        counts, rows = evaluate(binary, work)
    if sha(binary) != digest or input_digests() != inputs:
        raise RuntimeError("ablation inputs changed during measurement")
    table = markdown(rows)
    report = dict(schema=1, fplint_base=PIN, fplint_sha256=digest, toolchain=toolchain,
                  inputs_sha256=inputs,
                  case_counts=counts, verdict_counts=dict(Counter(row["verdict"] for row in rows)),
                  rules=rows, markdown=table)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".ablation-report-", dir=args.out.parent) as scratch:
        output = Path(scratch) / args.out.name
        output.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n")
        output.replace(args.out)
    print(table)


if __name__ == "__main__":
    main()
