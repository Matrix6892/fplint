//! Pure domain model, libtest failure classifier, 2/2 reproducibility logic,
//! and compact/JSON renderers for `fplint review`.

use super::{
    args::Format,
    diff::{syntax::Syntax, IntegrityKind},
    json::{array, escape_json_str as quote, object},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::RangeInclusive,
};

pub const REVIEW_SCHEMA_VERSION: usize = 1;

/// Map `IntegrityKind` to its canonical policy identifier.
pub fn test_edit_kind_label(kind: &IntegrityKind) -> &'static str {
    match kind {
        IntegrityKind::DeletedTest => "deleted",
        IntegrityKind::ChangedAssertion => "changed-assertion",
        IntegrityKind::IgnoredTest => "ignored",
        IntegrityKind::WeakAssertion => "weak",
        IntegrityKind::EmptyTest => "empty",
        IntegrityKind::HiddenProduction => "hidden-production",
    }
}

/// Validate a policy test-edit kind name (`--block-test-edit` or `review_block_test_edits`).
pub fn parse_test_edit_kind(raw: &str) -> Result<&'static str, String> {
    match raw {
        "deleted" | "DeletedTest" => Ok("deleted"),
        "changed-assertion" | "ChangedAssertion" => Ok("changed-assertion"),
        "ignored" | "IgnoredTest" => Ok("ignored"),
        "weak" | "WeakAssertion" => Ok("weak"),
        "empty" | "EmptyTest" => Ok("empty"),
        "hidden-production" | "HiddenProduction" => Ok("hidden-production"),
        "all" => Ok("all"),
        other => Err(format!(
            "unknown test-edit kind `{other}` (expected deleted, changed-assertion, ignored, weak, empty, hidden-production, or all)"
        )),
    }
}

pub fn blocks_test_edit(policy: &[String], kind_label: &str) -> bool {
    policy.iter().any(|entry| {
        parse_test_edit_kind(entry)
            .ok()
            .is_some_and(|k| k == "all" || k == kind_label)
    })
}

/// Exact test-item line spans per file (used to distinguish production panics from inline `#[cfg(test)]` panics).
pub type TestLineMap = BTreeMap<String, Vec<RangeInclusive<usize>>>;

pub fn collect_test_line_map(sources: &[(String, String)]) -> TestLineMap {
    let mut map = BTreeMap::new();
    for (file, src) in sources {
        let s = Syntax::new(src);
        let mut ranges = Vec::new();
        for item in &s.test_items {
            let start = s.tokens.get(item.start).map_or(0, |t| t.line);
            let end = item
                .end
                .checked_sub(1)
                .and_then(|idx| s.tokens.get(idx))
                .map_or(start, |t| t.line);
            if start > 0 && end >= start {
                ranges.push(start..=end);
            }
        }
        if !ranges.is_empty() {
            map.insert(file.clone(), ranges);
        }
    }
    map
}

pub fn is_production_site(
    raw_file: &str,
    line: usize,
    prod_files: &BTreeSet<String>,
    test_lines: &TestLineMap,
) -> bool {
    let norm = raw_file.replace('\\', "/");
    let norm = norm.strip_prefix("./").unwrap_or(&norm);
    if norm.starts_with("tests/") || norm.contains("/tests/") || norm.ends_with("tests.rs") {
        return false;
    }
    let matched = prod_files.get(norm).or_else(|| {
        let suffix = format!("/{norm}");
        let mut hits = prod_files.iter().filter(|p| p.ends_with(&suffix));
        let first = hits.next()?;
        hits.next().is_none().then_some(first)
    });
    let Some(repo_file) = matched else {
        return false;
    };
    let in_test_item = test_lines
        .get(repo_file)
        .is_some_and(|ranges| ranges.iter().any(|r| r.contains(&line)));
    !in_test_item
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SingleRunOutcome {
    Passed,
    AssertionFailure {
        location: Option<String>,
        detail: String,
    },
    ProdPanic {
        location: String,
        detail: String,
    },
    HarnessFailure {
        location: Option<String>,
        detail: String,
    },
    CompileError(String),
    TimedOut,
    Inconclusive(String),
}

fn count_test_status(stdout: &str, test_name: &str, state: &str) -> usize {
    let normal = format!("test {test_name} ... {state}");
    let should_panic = format!("test {test_name} - should panic ... {state}");
    stdout
        .lines()
        .filter_map(|line| {
            line.strip_prefix(&normal)
                .or_else(|| line.strip_prefix(&should_panic))
        })
        .filter(|tail| tail.is_empty() || (state == "ignored" && tail.starts_with(", ")))
        .count()
}

fn classify_failure_section(
    test_name: &str,
    stdout: &str,
    stderr: &str,
    prod_files: &BTreeSet<String>,
    test_lines: &TestLineMap,
) -> SingleRunOutcome {
    let section = extract_failure_section(stdout, test_name).unwrap_or(stdout);
    if section.contains("note: test did not panic as expected") {
        return SingleRunOutcome::AssertionFailure {
            location: None,
            detail: "test did not panic as expected".into(),
        };
    }
    if let Some(note) = extract_should_panic_mismatch(section) {
        return SingleRunOutcome::AssertionFailure {
            location: None,
            detail: note,
        };
    }
    let Some((raw_file, line, col, message)) = parse_panic_header(section) else {
        let fallback = first_meaningful_error(section, stderr);
        return SingleRunOutcome::HarnessFailure {
            location: None,
            detail: fallback,
        };
    };
    let norm_file = raw_file.replace('\\', "/");
    let location = format!("{norm_file}:{line}:{col}");
    if is_assertion_message(&message) {
        return SingleRunOutcome::AssertionFailure {
            location: Some(location),
            detail: message,
        };
    }
    if is_production_site(&norm_file, line, prod_files, test_lines)
        || is_stdlib_runtime_panic(&norm_file, &message)
    {
        return SingleRunOutcome::ProdPanic {
            location,
            detail: message,
        };
    }
    SingleRunOutcome::HarnessFailure {
        location: Some(location),
        detail: message,
    }
}

fn is_stdlib_runtime_panic(norm_file: &str, message: &str) -> bool {
    let in_stdlib = norm_file.starts_with("library/core/")
        || norm_file.starts_with("library/alloc/")
        || norm_file.contains("/library/core/")
        || norm_file.contains("/library/alloc/");
    if !in_stdlib {
        return false;
    }
    let m = message.trim_start();
    m.starts_with("index out of bounds:")
        || m.starts_with("range start index ")
        || m.starts_with("range end index ")
        || m.starts_with("slice index starts at ")
        || m.starts_with("byte index ")
        || m.starts_with("attempt to ")
        || m.starts_with("capacity overflow")
}

/// Parse one exact single-test run into a structured failure cause.
pub fn parse_test_run(
    test_name: &str,
    timed_out: bool,
    exit_ok: bool,
    stdout: &str,
    stderr: &str,
    prod_files: &BTreeSet<String>,
    test_lines: &TestLineMap,
) -> SingleRunOutcome {
    if timed_out {
        return SingleRunOutcome::TimedOut;
    }
    if !exit_ok && stderr.contains("could not compile") {
        return SingleRunOutcome::CompileError(extract_compile_error(stderr));
    }
    let ok_count = count_test_status(stdout, test_name, "ok");
    let fail_count = count_test_status(stdout, test_name, "FAILED");
    let ignored_count = count_test_status(stdout, test_name, "ignored");
    if exit_ok && ok_count == 1 && fail_count == 0 {
        return SingleRunOutcome::Passed;
    }
    if fail_count == 1 && ok_count == 0 {
        return classify_failure_section(test_name, stdout, stderr, prod_files, test_lines);
    }
    if exit_ok && ignored_count == 1 && ok_count == 0 && fail_count == 0 {
        return SingleRunOutcome::Inconclusive(format!("test `{test_name}` is ignored"));
    }
    if exit_ok && ok_count == 0 && fail_count == 0 {
        return SingleRunOutcome::Inconclusive(format!(
            "test `{test_name}` was not executed (0 matching tests)"
        ));
    }
    if !exit_ok {
        return SingleRunOutcome::HarnessFailure {
            location: None,
            detail: first_meaningful_error(stderr, stdout),
        };
    }
    SingleRunOutcome::Inconclusive(first_meaningful_error(stderr, stdout))
}

/// Parse one batched `--exact --format pretty` run across multiple tests in one binary.
///
/// Any test whose outcome cannot be cleanly attributed (e.g. batch aborted/timed out before
/// printing `test result:`) is omitted so the caller can re-run only that test individually.
pub fn parse_batch_test_run(
    names: &[String],
    timed_out: bool,
    exit_ok: bool,
    stdout: &str,
    stderr: &str,
    prod_files: &BTreeSet<String>,
    test_lines: &TestLineMap,
) -> BTreeMap<String, SingleRunOutcome> {
    let mut out = BTreeMap::new();
    if timed_out {
        return out;
    }
    if !exit_ok && stderr.contains("could not compile") {
        let err = extract_compile_error(stderr);
        for name in names {
            out.insert(name.clone(), SingleRunOutcome::CompileError(err.clone()));
        }
        return out;
    }
    let batch_finished = stdout.lines().any(|l| l.starts_with("test result: "));
    if !batch_finished {
        return out;
    }
    for name in names {
        let ok_count = count_test_status(stdout, name, "ok");
        let fail_count = count_test_status(stdout, name, "FAILED");
        let ignored_count = count_test_status(stdout, name, "ignored");
        if ok_count == 1 && fail_count == 0 && ignored_count == 0 {
            out.insert(name.clone(), SingleRunOutcome::Passed);
        } else if fail_count == 1 && ok_count == 0 {
            out.insert(
                name.clone(),
                classify_failure_section(name, stdout, stderr, prod_files, test_lines),
            );
        } else if ignored_count == 1 && ok_count == 0 && fail_count == 0 {
            out.insert(
                name.clone(),
                SingleRunOutcome::Inconclusive(format!("test `{name}` is ignored")),
            );
        }
    }
    out
}

fn is_assertion_message(message: &str) -> bool {
    let trimmed = message.trim_start();
    trimmed.starts_with("assertion failed")
        || trimmed.starts_with("assertion `")
        || trimmed.starts_with("assertion left ")
        || trimmed.starts_with("explicit panic in assertion")
}

fn extract_failure_section<'a>(stdout: &'a str, test_name: &str) -> Option<&'a str> {
    let header = format!("---- {test_name} stdout ----");
    let start = stdout.find(&header)? + header.len();
    let rest = &stdout[start..];
    let end = [
        rest.find("\nfailures:\n"),
        rest.find("\r\nfailures:\r\n"),
        rest.find("\n---- "),
        rest.find("\r\n---- "),
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(rest.len());
    Some(&rest[..end])
}

fn extract_should_panic_mismatch(section: &str) -> Option<String> {
    let marker = "note: panic did not contain expected string";
    let start = section.find(marker)?;
    let lines: Vec<&str> = section[start..]
        .lines()
        .take(3)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    Some(lines.join(" | "))
}

/// Supports both Rust >=1.73 (`panicked at file:line:col:\nmsg`) and legacy (`panicked at 'msg', file:line:col`).
fn parse_panic_header(section: &str) -> Option<(String, usize, usize, String)> {
    let lines: Vec<&str> = section.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        let Some(after) = line.split_once("panicked at ").map(|(_, r)| r.trim()) else {
            continue;
        };
        if let Some(loc_raw) = after.strip_suffix(':') {
            if let Some((file, ln, col)) = parse_file_line_col(loc_raw) {
                let mut msg_parts = Vec::new();
                for next in lines.iter().skip(idx + 1) {
                    let t = next.trim();
                    if t.is_empty()
                        || t.starts_with("note: run with")
                        || t.starts_with("stack backtrace:")
                    {
                        break;
                    }
                    msg_parts.push(t);
                    if msg_parts.len() >= 4 {
                        break;
                    }
                }
                let msg = cap_text(&msg_parts.join(" | "), 220);
                return Some((file, ln, col, msg));
            }
        }
        if let Some((quoted, loc_raw)) = after.rsplit_once(", ") {
            if let Some((file, ln, col)) = parse_file_line_col(loc_raw) {
                let msg = quoted.trim_matches('\'').to_owned();
                return Some((file, ln, col, cap_text(&msg, 220)));
            }
        }
        if let Some(hit) = parse_legacy_multiline_panic(after, &lines[idx + 1..]) {
            return Some(hit);
        }
    }
    None
}

/// Rust <1.73 `assert_eq!`/`assert_ne!` panics span multiple lines before `', file:line:col`.
fn parse_legacy_multiline_panic(
    after: &str,
    rest: &[&str],
) -> Option<(String, usize, usize, String)> {
    let first = after.strip_prefix('\'')?;
    let mut parts = vec![first.trim().to_owned()];
    for next in rest.iter().take(6) {
        let t = next.trim();
        if let Some((before_loc, loc_raw)) = t.rsplit_once("', ") {
            if let Some((file, ln, col)) = parse_file_line_col(loc_raw) {
                if !before_loc.is_empty() {
                    parts.push(before_loc.to_owned());
                }
                return Some((file, ln, col, cap_text(&parts.join(" | "), 220)));
            }
        }
        if t.is_empty() || t.starts_with("note: run with") || t.starts_with("stack backtrace:") {
            break;
        }
        parts.push(t.to_owned());
    }
    None
}

fn parse_file_line_col(raw: &str) -> Option<(String, usize, usize)> {
    let (before_col, col_s) = raw.rsplit_once(':')?;
    let (file, line_s) = before_col.rsplit_once(':')?;
    let line = line_s.parse::<usize>().ok()?;
    let col = col_s.parse::<usize>().ok()?;
    (!file.is_empty()).then(|| (file.to_owned(), line, col))
}

pub fn extract_compile_error(stderr: &str) -> String {
    let first = stderr
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("error[") || l.starts_with("error:"))
        .unwrap_or("could not compile base with overlaid tests");
    cap_text(first, 180)
}

fn first_meaningful_error(primary: &str, secondary: &str) -> String {
    for src in [primary, secondary] {
        if let Some(line) = src
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("running ") && !l.starts_with("test result:"))
        {
            return cap_text(line, 180);
        }
    }
    "test did not produce a parseable result".into()
}

fn cap_text(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterfactualKind {
    ConfirmedRegressionAssertion,
    ConfirmedRegressionProdPanic,
    UnchangedBehavior,
    Inconclusive,
    Flaky,
    CandidateFailed,
}

impl CounterfactualKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::ConfirmedRegressionAssertion => "confirmed-regression (assertion)",
            Self::ConfirmedRegressionProdPanic => "confirmed-regression (prod-panic)",
            Self::UnchangedBehavior => "unchanged-behavior",
            Self::Inconclusive => "inconclusive",
            Self::Flaky => "flaky",
            Self::CandidateFailed => "candidate-failed",
        }
    }

    pub fn is_confirmed_regression(self) -> bool {
        matches!(
            self,
            Self::ConfirmedRegressionAssertion | Self::ConfirmedRegressionProdPanic
        )
    }

    pub fn link_label(self) -> &'static str {
        if self.is_confirmed_regression() {
            "patch-differential"
        } else {
            "none"
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CounterfactualEvidence {
    pub test_name: String,
    pub source_file: String,
    pub kind: CounterfactualKind,
    pub base_sha: String,
    pub location: Option<String>,
    pub detail: String,
    pub runs: String,
}

/// Reconcile 2 candidate runs and 2 base runs under the exact 2/2 reproducibility contract.
pub fn reconcile_counterfactual(
    test_name: &str,
    base_sha: &str,
    cand: &[SingleRunOutcome; 2],
    base: &[SingleRunOutcome; 2],
) -> CounterfactualEvidence {
    let mk = |kind, location, detail: String, runs: &str| CounterfactualEvidence {
        test_name: test_name.to_owned(),
        source_file: String::new(),
        kind,
        base_sha: base_sha.to_owned(),
        location,
        detail,
        runs: runs.to_owned(),
    };
    if let Some((kind, loc, detail, runs)) = check_candidate_runs(cand) {
        return mk(kind, loc, detail, runs);
    }
    let (kind, loc, detail, runs) = classify_base_pair(base);
    mk(kind, loc, detail, runs)
}

// Libtest prints diagnostic context (for example a child process's stdout) after
// the panic headline. It can contain per-run paths or commit IDs. Keep it in the
// report, but compare the failure kind, source coordinates and headline.
fn same_observation(first: &SingleRunOutcome, second: &SingleRunOutcome) -> bool {
    use SingleRunOutcome::{AssertionFailure, ProdPanic};
    let (a, b) = match (first, second) {
        (
            AssertionFailure {
                location: Some(x),
                detail: a,
            },
            AssertionFailure {
                location: Some(y),
                detail: b,
            },
        ) if x == y => (a, b),
        (
            ProdPanic {
                location: x,
                detail: a,
            },
            ProdPanic {
                location: y,
                detail: b,
            },
        ) if x == y => (a, b),
        _ => return first == second,
    };
    a.split(" | ").next() == b.split(" | ").next()
}

fn check_candidate_runs(
    cand: &[SingleRunOutcome; 2],
) -> Option<(CounterfactualKind, Option<String>, String, &'static str)> {
    match (&cand[0], &cand[1]) {
        (SingleRunOutcome::Passed, SingleRunOutcome::Passed) => None,
        (SingleRunOutcome::Inconclusive(detail), _)
        | (_, SingleRunOutcome::Inconclusive(detail)) => Some((
            CounterfactualKind::Inconclusive,
            None,
            detail.clone(),
            "inconclusive",
        )),
        (SingleRunOutcome::TimedOut, _) | (_, SingleRunOutcome::TimedOut) => Some((
            CounterfactualKind::Inconclusive,
            None,
            "candidate test timed out".into(),
            "timeout",
        )),
        (first, second) if !same_observation(first, second) => Some((
            CounterfactualKind::Flaky,
            None,
            format!(
                "candidate diverged across 2 runs: {} vs {}",
                outcome_detail(first),
                outcome_detail(second)
            ),
            "diverged on candidate",
        )),
        (first, _) => Some((
            CounterfactualKind::CandidateFailed,
            outcome_location(first),
            outcome_detail(first),
            "0/2 candidate",
        )),
    }
}

fn classify_base_pair(
    base: &[SingleRunOutcome; 2],
) -> (CounterfactualKind, Option<String>, String, &'static str) {
    match (&base[0], &base[1]) {
        (SingleRunOutcome::Passed, SingleRunOutcome::Passed) => (
            CounterfactualKind::UnchangedBehavior,
            None,
            "passed 2/2 on base and 2/2 on candidate".into(),
            "2/2",
        ),
        (SingleRunOutcome::AssertionFailure { location, detail }, _)
            if same_observation(&base[0], &base[1]) =>
        {
            (
                CounterfactualKind::ConfirmedRegressionAssertion,
                location.clone(),
                detail.clone(),
                "2/2",
            )
        }
        (SingleRunOutcome::ProdPanic { location, detail }, _)
            if same_observation(&base[0], &base[1]) =>
        {
            (
                CounterfactualKind::ConfirmedRegressionProdPanic,
                Some(location.clone()),
                detail.clone(),
                "2/2",
            )
        }
        (SingleRunOutcome::CompileError(r), _) | (_, SingleRunOutcome::CompileError(r)) => (
            CounterfactualKind::Inconclusive,
            None,
            format!("base compile error: {r}"),
            "base build failed",
        ),
        (SingleRunOutcome::TimedOut, _) | (_, SingleRunOutcome::TimedOut) => (
            CounterfactualKind::Inconclusive,
            None,
            "base test timed out".into(),
            "timeout",
        ),
        (SingleRunOutcome::HarnessFailure { location, detail }, _)
        | (_, SingleRunOutcome::HarnessFailure { location, detail }) => (
            CounterfactualKind::Inconclusive,
            location.clone(),
            format!("test harness/input failure on base: {detail}"),
            "harness failure",
        ),
        (SingleRunOutcome::Inconclusive(r), _) | (_, SingleRunOutcome::Inconclusive(r)) => (
            CounterfactualKind::Inconclusive,
            None,
            r.clone(),
            "inconclusive",
        ),
        (a, b) => (
            CounterfactualKind::Flaky,
            outcome_location(a).or_else(|| outcome_location(b)),
            format!(
                "base outcomes diverged across 2 runs: {} vs {}",
                outcome_detail(a),
                outcome_detail(b)
            ),
            "diverged 2/2",
        ),
    }
}

fn outcome_location(o: &SingleRunOutcome) -> Option<String> {
    match o {
        SingleRunOutcome::AssertionFailure { location, .. }
        | SingleRunOutcome::HarnessFailure { location, .. } => location.clone(),
        SingleRunOutcome::ProdPanic { location, .. } => Some(location.clone()),
        SingleRunOutcome::Passed
        | SingleRunOutcome::CompileError(_)
        | SingleRunOutcome::TimedOut
        | SingleRunOutcome::Inconclusive(_) => None,
    }
}

fn outcome_detail(o: &SingleRunOutcome) -> String {
    match o {
        SingleRunOutcome::Passed => "passed".into(),
        SingleRunOutcome::AssertionFailure { detail, .. }
        | SingleRunOutcome::ProdPanic { detail, .. }
        | SingleRunOutcome::HarnessFailure { detail, .. }
        | SingleRunOutcome::CompileError(detail)
        | SingleRunOutcome::Inconclusive(detail) => detail.clone(),
        SingleRunOutcome::TimedOut => "timed out".into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolChange {
    Added,
    Modified,
    Deleted,
}

impl SymbolChange {
    pub fn label(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedSymbol {
    pub change_kind: SymbolChange,
    pub file: String,
    pub line: usize,
    pub qualified_name: String,
    pub signature: String,
    pub signature_changed: bool,
    pub policy_status: String,
    pub effect_tag: String,
    pub callers: Vec<String>,
    pub unresolved: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestEditRecord {
    pub file: String,
    pub line: usize,
    pub test: String,
    pub kind: String,
    pub blocking: bool,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayRecord {
    pub path: String,
    pub kind: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewVerdict {
    Pass,
    PolicyViolation,
    ReviewError,
}

impl ReviewVerdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::PolicyViolation => "policy_violation",
            Self::ReviewError => "review_error",
        }
    }

    pub fn exit_code(self) -> u8 {
        match self {
            Self::Pass => 0,
            Self::PolicyViolation => 1,
            Self::ReviewError => 2,
        }
    }
}

#[derive(Debug, Default)]
pub struct ReviewReport {
    pub base_sha: String,
    pub head_sha: Option<String>,
    pub candidate_label: String,
    pub range_desc: String,
    pub policy_source: String,
    pub changed_files: Vec<String>,
    pub changed_symbols: Vec<ChangedSymbol>,
    pub test_edits: Vec<TestEditRecord>,
    pub overlaid_inputs: Vec<OverlayRecord>,
    pub ambiguous_non_rs_changes: Vec<String>,
    pub counterfactual: Vec<CounterfactualEvidence>,
    pub policy_violations: Vec<String>,
    pub errors: Vec<String>,
    pub next_action: String,
}

impl ReviewReport {
    pub fn verdict(&self) -> ReviewVerdict {
        if !self.errors.is_empty() {
            ReviewVerdict::ReviewError
        } else if !self.policy_violations.is_empty() {
            ReviewVerdict::PolicyViolation
        } else {
            ReviewVerdict::Pass
        }
    }

    pub fn short_base(&self) -> &str {
        self.base_sha.get(..12).unwrap_or(&self.base_sha)
    }

    pub fn compute_next_action(&mut self) {
        if let Some(err) = self.errors.first() {
            self.next_action = format!("fix review error: {err}");
            return;
        }
        if let Some(v) = self.policy_violations.first() {
            self.next_action = format!("resolve blocking policy violation: {v}");
            return;
        }
        if let Some(flaky) = self
            .counterfactual
            .iter()
            .find(|c| c.kind == CounterfactualKind::Flaky)
        {
            self.next_action = format!(
                "stabilize non-deterministic test `{}` before merging",
                flaky.test_name
            );
            return;
        }
        let confirmed_count = self
            .counterfactual
            .iter()
            .filter(|c| c.kind.is_confirmed_regression())
            .count();
        let inconclusive = self
            .counterfactual
            .iter()
            .find(|c| c.kind == CounterfactualKind::Inconclusive);
        let inconclusive_count = self
            .counterfactual
            .iter()
            .filter(|c| c.kind == CounterfactualKind::Inconclusive)
            .count();
        if let Some(reg) = self
            .counterfactual
            .iter()
            .find(|c| c.kind.is_confirmed_regression())
        {
            let unchanged_count = self
                .counterfactual
                .iter()
                .filter(|c| c.kind == CounterfactualKind::UnchangedBehavior)
                .count();
            self.next_action = match (inconclusive, unchanged_count) {
                (Some(inc), 0) => format!(
                    "{confirmed_count} regression test(s) confirmed (e.g. `{}`: {}); {inconclusive_count} secondary test(s) inconclusive (e.g. `{}`) — ready for merge review if unrelated",
                    reg.test_name,
                    reg.kind.label(),
                    inc.test_name
                ),
                (Some(inc), u) => format!(
                    "{confirmed_count} regression test(s) confirmed (e.g. `{}`: {}); {u} unchanged-behavior and {inconclusive_count} inconclusive test(s) (e.g. `{}`) are secondary — ready for merge review if unrelated",
                    reg.test_name,
                    reg.kind.label(),
                    inc.test_name
                ),
                (None, u) if u > 0 => format!(
                    "{confirmed_count} regression test(s) confirmed (e.g. `{}`: {}); {u} unchanged-behavior test(s) are supplementary — ready for merge review",
                    reg.test_name,
                    reg.kind.label()
                ),
                (None, _) => format!(
                    "regression proven by `{}` ({}); ready for merge review",
                    reg.test_name,
                    reg.kind.label()
                ),
            };
            return;
        }
        if let Some(inc) = inconclusive {
            self.next_action = format!(
                "inspect inconclusive counterfactual for `{}` ({})",
                inc.test_name, inc.detail
            );
            return;
        }
        if !self.test_edits.is_empty() {
            self.next_action = format!(
                "inspect {} advisory test edit(s) in diff before merge",
                self.test_edits.len()
            );
            return;
        }
        if self.changed_files.is_empty() {
            self.next_action =
                "empty diff; pass `<base>..<head>` or `--merge-base <branch>` for committed PRs"
                    .into();
            return;
        }
        self.next_action =
            "no blocking findings; add a failing-on-base regression test if this patch fixes a bug"
                .into();
    }

    pub fn render(&self, format: &Format, budget: usize, full: bool) -> String {
        match format {
            Format::Json => self.render_json(),
            Format::Compact => self.render_compact(budget, full),
        }
    }

    fn render_compact(&self, budget: usize, full: bool) -> String {
        let mut rows = vec![format!(
            "review: {} | base={} | verdict={}",
            self.range_desc,
            self.short_base(),
            self.verdict().label()
        )];
        if !self.policy_source.is_empty() {
            rows.push(format!("policy source: {}", self.policy_source));
        }
        for err in &self.errors {
            rows.push(format!("error: {err}"));
        }
        for sym in &self.changed_symbols {
            let sig_mark = if sym.signature_changed {
                " [SIG-CHANGED]"
            } else {
                ""
            };
            rows.push(format!(
                "changed {}:{} {}{sig_mark} | policy={} | effects={}",
                sym.file, sym.line, sym.qualified_name, sym.policy_status, sym.effect_tag
            ));
            if sym.change_kind == SymbolChange::Deleted {
                rows.push(format!(
                    "  deleted on candidate; base signature: {}",
                    sym.signature
                ));
            }
            if !sym.callers.is_empty() {
                rows.push(format!("  callers: {}", sym.callers.join(", ")));
            }
            for u in sym.unresolved.iter().take(2) {
                rows.push(format!("  unknown: {u}"));
            }
        }
        for edit in &self.test_edits {
            let tag = if edit.blocking { "BLOCK" } else { "notice" };
            rows.push(format!(
                "test-edit [{tag}] {}:{} {} ({}): {}",
                edit.file, edit.line, edit.test, edit.kind, edit.snippet
            ));
        }
        if !self.overlaid_inputs.is_empty() {
            let list: Vec<String> = self
                .overlaid_inputs
                .iter()
                .map(|o| format!("{} ({})", o.path, o.kind))
                .collect();
            rows.push(format!("base-overlay: {}", list.join(", ")));
        }
        if !self.ambiguous_non_rs_changes.is_empty() {
            rows.push(format!(
                "non-rs-outside-tests: {}",
                self.ambiguous_non_rs_changes.join(", ")
            ));
        }
        for cf in &self.counterfactual {
            let loc = cf
                .location
                .as_deref()
                .map(|l| format!(" at {l}"))
                .unwrap_or_default();
            rows.push(format!(
                "verify {}: {} [{} | {}] ({}){loc} — {}",
                cf.test_name,
                cf.kind.label(),
                cf.kind.link_label(),
                cf.runs,
                cf.source_file,
                cf.detail
            ));
        }
        for v in &self.policy_violations {
            rows.push(format!("violation: {v}"));
        }
        rows.push(format!("next: {}", self.next_action));
        if full {
            return format!("{}\n", rows.join("\n"));
        }
        let limit = budget.max(80) * 4;
        let next_row = rows.pop();
        let mut accepted = Vec::new();
        let mut used = 0usize;
        let total = rows.len();
        for row in rows {
            let extra = row.len() + usize::from(!accepted.is_empty());
            if !accepted.is_empty() && used + extra > limit {
                break;
            }
            used += extra;
            accepted.push(row);
        }
        let omitted = total.saturating_sub(accepted.len());
        if omitted > 0 {
            accepted.push(format!("... (+{omitted} rows; pass --full)"));
        }
        if let Some(next) = next_row {
            accepted.push(next);
        }
        format!("{}\n", accepted.join("\n"))
    }

    fn render_json(&self) -> String {
        let head_val = self
            .head_sha
            .as_deref()
            .map(quote)
            .unwrap_or_else(|| "null".into());
        format!(
            "{}\n",
            object!(
                schema_version => REVIEW_SCHEMA_VERSION,
                verdict => quote(self.verdict().label()),
                base_sha => quote(&self.base_sha),
                head_sha => head_val,
                candidate => quote(&self.candidate_label),
                range => quote(&self.range_desc),
                policy_source => quote(&self.policy_source),
                changed_files => array(&self.changed_files, |f| quote(f)),
                changed_symbols => array(&self.changed_symbols, |s| object!(
                    file => quote(&s.file),
                    line => s.line,
                    qualified_name => quote(&s.qualified_name),
                    signature => quote(&s.signature),
                    signature_changed => s.signature_changed,
                    change_kind => quote(s.change_kind.label()),
                    policy_status => quote(&s.policy_status),
                    effect => quote(&s.effect_tag),
                    callers => array(&s.callers, |c| quote(c)),
                    unresolved => array(&s.unresolved, |u| quote(u))
                )),
                test_edits => array(&self.test_edits, |e| object!(
                    file => quote(&e.file),
                    line => e.line,
                    test => quote(&e.test),
                    kind => quote(&e.kind),
                    blocking => e.blocking,
                    snippet => quote(&e.snippet)
                )),
                overlaid_inputs => array(&self.overlaid_inputs, |o| object!(
                    path => quote(&o.path),
                    kind => quote(&o.kind)
                )),
                ambiguous_non_rs_changes => array(&self.ambiguous_non_rs_changes, |p| quote(p)),
                counterfactual => array(&self.counterfactual, |c| object!(
                    test => quote(&c.test_name),
                    source_file => quote(&c.source_file),
                    status => quote(c.kind.label()),
                    link => quote(c.kind.link_label()),
                    base_sha => quote(&c.base_sha),
                    location => c.location.as_deref().map(quote).unwrap_or_else(|| "null".into()),
                    detail => quote(&c.detail),
                    runs => quote(&c.runs)
                )),
                policy_violations => array(&self.policy_violations, |v| quote(v)),
                errors => array(&self.errors, |e| quote(e)),
                next_action => quote(&self.next_action)
            )
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prod_set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn incomplete_candidate_runs_keep_the_observed_cause() {
        let outcome = parse_test_run(
            "test",
            false,
            false,
            "running 1 test",
            "process aborted",
            &BTreeSet::new(),
            &TestLineMap::new(),
        );
        let classify = |o: SingleRunOutcome| {
            reconcile_counterfactual(
                "test",
                "base",
                &[o.clone(), o],
                &[SingleRunOutcome::Passed, SingleRunOutcome::Passed],
            )
            .kind
        };
        assert_eq!(classify(outcome), CounterfactualKind::CandidateFailed);
        assert_eq!(
            classify(SingleRunOutcome::TimedOut),
            CounterfactualKind::Inconclusive
        );
    }

    #[test]
    fn classifies_assertion_prod_panic_and_missing_fixture_separately() {
        let prods = prod_set(&["src/lib.rs", "src/parser.rs"]);
        let test_lines = collect_test_line_map(&[(
            "src/lib.rs".into(),
            "pub fn f() -> u8 { 1 }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn bad() { let _ = std::fs::read(\"x\").unwrap(); }\n}\n".into(),
        )]);

        let assert_out = "\nrunning 1 test\ntest boundary_at_10 ... FAILED\n\nfailures:\n\n---- boundary_at_10 stdout ----\n\nthread 'boundary_at_10' (12) panicked at tests\\price.rs:18:5:\nassertion `left == right` failed\n  left: false\n right: true\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n\nfailures:\n    boundary_at_10\n";
        let r1 = parse_test_run(
            "boundary_at_10",
            false,
            false,
            assert_out,
            "",
            &prods,
            &test_lines,
        );
        assert!(matches!(
            r1,
            SingleRunOutcome::AssertionFailure { location: Some(ref l), ref detail }
                if l == "tests/price.rs:18:5" && detail.contains("left: false")
        ));

        let panic_out = "\nrunning 1 test\ntest rejects_empty ... FAILED\n\nfailures:\n\n---- rejects_empty stdout ----\nthread 'rejects_empty' panicked at src/parser.rs:42:12:\nindex out of bounds: the len is 0 but the index is 0\n\nfailures:\n    rejects_empty\n";
        let r2 = parse_test_run(
            "rejects_empty",
            false,
            false,
            panic_out,
            "",
            &prods,
            &test_lines,
        );
        assert!(matches!(
            r2,
            SingleRunOutcome::ProdPanic { ref location, ref detail }
                if location == "src/parser.rs:42:12" && detail.contains("index out of bounds")
        ));

        let missing_fixture_out = "\nrunning 1 test\ntest reads_fixture ... FAILED\n\nfailures:\n\n---- reads_fixture stdout ----\nthread 'reads_fixture' panicked at tests/csv.rs:14:58:\ncalled `Result::unwrap()` on an `Err` value: Os { code: 2, kind: NotFound, message: \"No such file or directory\" }\n\nfailures:\n    reads_fixture\n";
        let r3 = parse_test_run(
            "reads_fixture",
            false,
            false,
            missing_fixture_out,
            "",
            &prods,
            &test_lines,
        );
        assert!(
            matches!(r3, SingleRunOutcome::HarnessFailure { .. }),
            "{r3:?}"
        );

        // Panic inside inline `#[cfg(test)]` in `src/lib.rs` must be HarnessFailure, NOT ProdPanic.
        let inline_setup_out = "\nrunning 1 test\ntest tests::bad ... FAILED\n\nfailures:\n\n---- tests::bad stdout ----\nthread 'tests::bad' panicked at src/lib.rs:5:40:\ncalled `Result::unwrap()` on an `Err` value: Os { code: 2, kind: NotFound }\n\nfailures:\n    tests::bad\n";
        let r4 = parse_test_run(
            "tests::bad",
            false,
            false,
            inline_setup_out,
            "",
            &prods,
            &test_lines,
        );
        assert!(
            matches!(r4, SingleRunOutcome::HarnessFailure { .. }),
            "{r4:?}"
        );
    }

    #[test]
    fn repeatability_compares_panic_headlines_and_sites_before_diagnostics() {
        let observed = |description: &str| SingleRunOutcome::AssertionFailure {
            location: Some("tests/api.rs:7:5".into()),
            detail: description.into(),
        };
        let pair = [
            observed("assertion failed: ok | stdout=SHA1"),
            observed("assertion failed: ok | stdout=SHA2"),
        ];
        let pass = [SingleRunOutcome::Passed, SingleRunOutcome::Passed];
        assert_eq!(
            reconcile_counterfactual("case", "base", &pass, &pair).kind,
            CounterfactualKind::ConfirmedRegressionAssertion
        );
        assert_eq!(
            reconcile_counterfactual("case", "base", &pair, &pass).kind,
            CounterfactualKind::CandidateFailed
        );
        assert!(!same_observation(
            &pair[0],
            &observed("assertion failed: different")
        ));
    }

    #[test]
    fn reconcile_requires_identical_failure_site_and_message_across_two_runs() {
        let a1 = SingleRunOutcome::AssertionFailure {
            location: Some("tests/a.rs:10:5".into()),
            detail: "assertion failed: x >= 10".into(),
        };
        let a2 = SingleRunOutcome::AssertionFailure {
            location: Some("tests/a.rs:14:5".into()),
            detail: "assertion failed: y == 2".into(),
        };
        let same = reconcile_counterfactual(
            "boundary",
            "abc1234",
            &[SingleRunOutcome::Passed, SingleRunOutcome::Passed],
            &[a1.clone(), a1.clone()],
        );
        assert_eq!(same.kind, CounterfactualKind::ConfirmedRegressionAssertion);
        assert_eq!(same.runs, "2/2");

        let diverged = reconcile_counterfactual(
            "boundary",
            "abc1234",
            &[SingleRunOutcome::Passed, SingleRunOutcome::Passed],
            &[a1, a2],
        );
        assert_eq!(diverged.kind, CounterfactualKind::Flaky);
    }

    #[test]
    fn json_render_is_valid_json() {
        let mut r = ReviewReport {
            base_sha: "0123456789abcdef".into(),
            head_sha: None,
            candidate_label: "WORKTREE".into(),
            range_desc: "0123456789ab..WORKTREE".into(),
            ..ReviewReport::default()
        };
        r.compute_next_action();
        let encoded = r.render(&Format::Json, 200, true);
        let parsed = super::super::json::parse(&encoded).unwrap();
        assert_eq!(
            parsed
                .get("verdict")
                .and_then(super::super::json::Json::text),
            Some("pass")
        );
        assert_eq!(
            parsed
                .get("schema_version")
                .and_then(super::super::json::Json::number),
            Some(1)
        );
    }

    #[test]
    fn batch_parser_isolates_adjacent_failures_passes_and_crashes() {
        let prods = prod_set(&["src/parser.rs"]);
        let test_lines = TestLineMap::new();
        let batch_out = "\nrunning 4 tests\n\
            test ok_case ... ok\n\
            test ignored_case ... ignored\n\
            test assert_case ... FAILED\n\
            test panic_case ... FAILED\n\n\
            failures:\n\n\
            ---- assert_case stdout ----\n\
            thread 'assert_case' panicked at tests/a.rs:10:5:\n\
            assertion `left == right` failed\n  left: 1\n right: 2\n\n\
            ---- panic_case stdout ----\n\
            thread 'panic_case' panicked at src/parser.rs:7:9:\n\
            index out of bounds\n\n\
            failures:\n    assert_case\n    panic_case\n\n\
            test result: FAILED. 1 passed; 2 failed; 1 ignored; 0 measured; 0 filtered out\n";
        let names: Vec<String> = ["ok_case", "ignored_case", "assert_case", "panic_case"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let parsed = parse_batch_test_run(&names, false, false, batch_out, "", &prods, &test_lines);
        assert_eq!(parsed.get("ok_case"), Some(&SingleRunOutcome::Passed));
        assert!(matches!(
            parsed.get("ignored_case"),
            Some(SingleRunOutcome::Inconclusive(m)) if m.contains("ignored")
        ));
        assert!(matches!(
            parsed.get("assert_case"),
            Some(SingleRunOutcome::AssertionFailure { location: Some(l), detail })
                if l == "tests/a.rs:10:5" && !detail.contains("index out of bounds")
        ));
        assert!(matches!(
            parsed.get("panic_case"),
            Some(SingleRunOutcome::ProdPanic { location, detail })
                if location == "src/parser.rs:7:9" && detail.contains("index out of bounds")
        ));

        // Crashed/aborted batch without `test result:` must return empty so caller isolates individually.
        let crashed = "\nrunning 2 tests\ntest ok_case ... ok\n";
        let partial = parse_batch_test_run(&names, false, false, crashed, "", &prods, &test_lines);
        assert!(partial.is_empty());
    }

    #[test]
    fn parses_legacy_rust_1_63_multiline_assert_eq_panic() {
        let prods = prod_set(&["src/rules.rs"]);
        let test_lines = TestLineMap::new();
        let legacy_out = "\nrunning 1 test\n\
            test boundary ... FAILED\n\n\
            failures:\n\n\
            ---- boundary stdout ----\n\
            thread 'boundary' panicked at 'assertion failed: `(left == right)`\n\
              left: `0`,\n\
             right: `500`', tests/pricing.rs:20:5\n\
            note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n\n\
            failures:\n    boundary\n";
        let outcome = parse_test_run(
            "boundary",
            false,
            false,
            legacy_out,
            "",
            &prods,
            &test_lines,
        );
        assert!(
            matches!(
                outcome,
                SingleRunOutcome::AssertionFailure { location: Some(ref loc), ref detail }
                    if loc == "tests/pricing.rs:20:5"
                        && detail.starts_with("assertion failed: `(left == right)`")
                        && detail.contains("right: `500`")
            ),
            "unexpected outcome: {outcome:?}"
        );
    }

    #[test]
    fn next_action_notes_supplementary_unchanged_tests_when_regression_is_confirmed() {
        let mut rep = ReviewReport {
            counterfactual: vec![
                CounterfactualEvidence {
                    source_file: "tests/a.rs".into(),
                    test_name: "smoke".into(),
                    kind: CounterfactualKind::UnchangedBehavior,
                    base_sha: "abc".into(),
                    location: None,
                    detail: "passed on base".into(),
                    runs: "2/2".into(),
                },
                CounterfactualEvidence {
                    source_file: "tests/a.rs".into(),
                    test_name: "boundary".into(),
                    kind: CounterfactualKind::ConfirmedRegressionAssertion,
                    base_sha: "abc".into(),
                    location: Some("tests/a.rs:10:5".into()),
                    detail: "assertion failed".into(),
                    runs: "2/2".into(),
                },
            ],
            ..ReviewReport::default()
        };
        rep.compute_next_action();
        assert!(
            rep.next_action.contains("1 regression test(s) confirmed")
                && rep.next_action.contains("1 unchanged-behavior test(s) are supplementary")
                && rep.next_action.contains("ready for merge review"),
            "unexpected next_action: {}",
            rep.next_action
        );
    }

    #[test]
    fn stdlib_slice_and_utf8_panics_classify_as_prod_panic_while_harness_stays_inconclusive() {
        let prods = prod_set(&["src/eval.rs"]);
        let test_lines = TestLineMap::new();
        let slice_panic = "\nrunning 1 test\n\
            test bounds ... FAILED\n\n\
            failures:\n\n\
            ---- bounds stdout ----\n\
            thread 'bounds' panicked at 'range start index 10 out of range for slice of length 3', library/core/src/slice/index.rs:73:5\n\
            failures:\n    bounds\n";
        let out_slice = parse_test_run("bounds", false, false, slice_panic, "", &prods, &test_lines);
        assert!(
            matches!(out_slice, SingleRunOutcome::ProdPanic { ref location, ref detail }
                if location == "library/core/src/slice/index.rs:73:5"
                    && detail.contains("range start index 10")),
            "expected ProdPanic, got {out_slice:?}"
        );

        let utf8_panic = "\nrunning 1 test\n\
            test utf8 ... FAILED\n\n\
            failures:\n\n\
            ---- utf8 stdout ----\n\
            thread 'utf8' panicked at /rustc/abc123/library/core/src/str/mod.rs:123:9:\n\
            byte index 1 is not a char boundary; it is inside 'é'\n\
            failures:\n    utf8\n";
        let out_utf8 = parse_test_run("utf8", false, false, utf8_panic, "", &prods, &test_lines);
        assert!(
            matches!(out_utf8, SingleRunOutcome::ProdPanic { .. }),
            "expected ProdPanic for UTF-8 slice boundary, got {out_utf8:?}"
        );

        let harness_unwrap = "\nrunning 1 test\n\
            test harness ... FAILED\n\n\
            failures:\n\n\
            ---- harness stdout ----\n\
            thread 'harness' panicked at 'called `Result::unwrap()` on an `Err` value: Os { code: 2 }', tests/a.rs:12:5\n\
            failures:\n    harness\n";
        let out_harness = parse_test_run("harness", false, false, harness_unwrap, "", &prods, &test_lines);
        assert!(
            matches!(out_harness, SingleRunOutcome::HarnessFailure { .. }),
            "expected HarnessFailure for test-file unwrap, got {out_harness:?}"
        );
    }

    #[test]
    fn next_action_keeps_confirmed_regression_primary_when_secondary_inconclusive_exists() {
        let mut rep = ReviewReport {
            counterfactual: vec![
                CounterfactualEvidence {
                    source_file: "tests/a.rs".into(),
                    test_name: "secondary_inc".into(),
                    kind: CounterfactualKind::Inconclusive,
                    base_sha: "abc".into(),
                    location: None,
                    detail: "harness failure".into(),
                    runs: "harness failure".into(),
                },
                CounterfactualEvidence {
                    source_file: "tests/a.rs".into(),
                    test_name: "real_reg".into(),
                    kind: CounterfactualKind::ConfirmedRegressionProdPanic,
                    base_sha: "abc".into(),
                    location: Some("src/eval.rs:10:5".into()),
                    detail: "index out of bounds".into(),
                    runs: "2/2".into(),
                },
            ],
            ..ReviewReport::default()
        };
        rep.compute_next_action();
        assert!(
            rep.next_action.contains("1 regression test(s) confirmed")
                && rep.next_action.contains("secondary test(s) inconclusive")
                && rep.next_action.contains("ready for merge review"),
            "unexpected next_action: {}",
            rep.next_action
        );
    }
}
