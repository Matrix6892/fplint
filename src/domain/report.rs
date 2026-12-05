//! Результат анализа и его текстовое представление.

use super::json::{array, escape_json_str as quote, object};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt;

/// Принцип из промпта, на который ссылается диагностика.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Principle {
    P1,
    P2,
    P3,
    P4,
    P5,
    P6,
    P7,
    /// Исключение из правила оформлено без причины.
    Exception,
}

impl fmt::Display for Principle {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Principle::P1 => "P1",
            Principle::P2 => "P2",
            Principle::P3 => "P3",
            Principle::P4 => "P4",
            Principle::P5 => "P5",
            Principle::P6 => "P6",
            Principle::P7 => "P7",
            Principle::Exception => "искл",
        };
        out.write_str(label)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warn,
    Advice,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Advice => "advice",
        }
    }
}

pub fn stable_id(rule: &str, file: &str, context: &str) -> String {
    let normalized = context.split_whitespace().collect::<Vec<_>>().join(" ");
    let key = [rule, file, &normalized].join("\0");
    let hash = key.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    format!("{hash:016x}")
}

/// Нарушение принципа. Порядок полей задаёт сортировку: файл, строка.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub severity: Severity,
    pub stable_id: String,
    pub principle: Principle,
    pub rule: String,
    pub hint: String,
}

impl Finding {
    pub fn source(
        path: &str,
        line: usize,
        principle: Principle,
        rule: &str,
        hint: String,
        lines: &[&str],
    ) -> Self {
        let context = lines.get(line.saturating_sub(1)).copied().unwrap_or("");
        let col = context.chars().take_while(|ch| ch.is_whitespace()).count() + 1;
        Self {
            file: path.to_owned(),
            line,
            col,
            principle,
            rule: rule.to_owned(),
            hint,
            severity: Severity::Error,
            stable_id: stable_id(rule, path, context),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CompileError {
    pub file: String,
    pub line: usize,
    pub message: String,
    pub rendered: String,
}

/// Диагностика компилятора или clippy вне таблицы принципов.
/// Блокирует, только если проект сам поднял её до уровня deny.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Warning {
    pub file: String,
    pub line: usize,
    pub rule: String,
    pub message: String,
    pub denied: bool,
}

/// Изменение в тестах, которое нужно объяснить в отчёте. Не блокирует.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Notice {
    pub file: String,
    pub message: String,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "Schema v2 reports each independent subprocess outcome as a boolean"
)]
#[derive(Debug, Default)]
pub struct Coverage {
    pub files_scanned: usize,
    pub clippy_ran: bool,
    pub clippy_exit_ok: bool,
    pub build_finished_ok: bool,
    pub git_diff_ok: bool,
    pub metadata_ok: bool,
    pub scope_desc: String,
    pub raw_clippy_bytes: usize,
    pub rendered_bytes: usize,
    pub skipped: Vec<String>,
}

impl Coverage {
    pub fn completeness(&self) -> &'static str {
        if self.skipped.is_empty() {
            "full"
        } else {
            "partial"
        }
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Obligation {
    pub file: String,
    pub line: usize,
    pub fn_name: String,
    pub kind: String,
}

#[derive(Debug, Default)]
pub struct Report {
    pub prior_sources: BTreeMap<String, Option<String>>,
    pub regression_tests: Vec<String>,
    pub repair_packet: Option<String>,
    pub changed_lines: BTreeMap<String, Vec<usize>>,
    pub verify_cargo: Option<String>,
    pub suppressed_rules: Vec<String>,
    pub token_budget: Option<usize>,
    pub obligations: Vec<Obligation>,
    pub coverage: Coverage,
    pub errors: Vec<CompileError>,
    pub findings: Vec<Finding>,
    pub warnings: Vec<Warning>,
    pub notices: Vec<Notice>,
    pub tool_problems: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    Partial,
    Violations,
    ToolFailure,
}

pub fn verdict(report: &Report) -> Verdict {
    let has_denied = report.warnings.iter().any(|w| w.denied);
    if !report.tool_problems.is_empty() {
        Verdict::ToolFailure
    } else if !report.errors.is_empty()
        || report.findings.iter().any(|f| f.severity == Severity::Error)
        || has_denied
    {
        Verdict::Violations
    } else if !report.coverage.skipped.is_empty() {
        Verdict::Partial
    } else {
        Verdict::Clean
    }
}

/// Одна строка на нарушение. Целиком печатается только первая ошибка компиляции:
/// остальные обычно следуют из неё.
fn render(report: &Report, full: bool) -> String {
    let mut lines: Vec<String> = Vec::new();

    if let Some(packet) = &report.repair_packet {
        lines.push(packet.clone());
    } else {
        for (i, error) in report.errors.iter().enumerate() {
            let detail = if (i == 0 || full) && !error.rendered.is_empty() {
                error.rendered.trim_end().to_owned()
            } else {
                format!("{}:{} error: {}", error.file, error.line, error.message)
            };
            lines.push(detail);
        }
    }
    lines.extend(report.findings.iter().map(|f| {
        let label = if f.severity == Severity::Error {
            String::new()
        } else {
            format!("{} ", f.severity.label())
        };
        format!(
            "{}:{} {label}{} {}: {}",
            f.file, f.line, f.principle, f.rule, f.hint
        )
    }));
    lines.extend(report.warnings.iter().map(|w| {
        let level = if w.denied { "deny" } else { "warn" };
        format!("{}:{} {level} {}: {}", w.file, w.line, w.rule, w.message)
    }));
    if !full {
        if let Some(budget) = report.token_budget {
            budget_diagnostics(&mut lines, budget);
        }
    }
    lines.extend(
        report
            .notices
            .iter()
            .map(|n| format!("{}: {}", n.file, n.message)),
    );
    lines.extend(report.tool_problems.iter().map(|p| format!("fplint: {p}")));
    lines.extend(summary(report));

    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// Approximate the token budget with four Unicode scalars per token. Keep the first
/// diagnostic actionable even when it alone exceeds the budget.
fn budget_diagnostics(lines: &mut Vec<String>, tokens: usize) {
    let mut used = 0usize;
    let bytes = tokens.saturating_mul(4);
    let count = lines
        .iter()
        .take_while(|s| {
            let first = used == 0;
            used = used.saturating_add(s.chars().count() + 1);
            first || used <= bytes
        })
        .count();
    let omitted = lines.len() - count;
    if omitted > 0 {
        lines.truncate(count);
        lines.push(format!("+{omitted} diagnostics (--full)"));
    }
}

fn summary(report: &Report) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    if !report.errors.is_empty() && report.repair_packet.is_none() {
        lines.push(format!(
            "fplint: код не компилируется, ошибок: {}. Исправь первую и перезапусти.",
            report.errors.len()
        ));
    }
    if !report.findings.is_empty() {
        lines.push(format!(
            "fplint: нарушений: {} ({})",
            report.findings.len(),
            per_principle(&report.findings)
        ));
    }
    let denied = report.warnings.iter().filter(|w| w.denied).count();
    if denied > 0 {
        lines.push(format!(
            "fplint: lint уровня deny: {denied}. Сборка с ними не проходит."
        ));
    }
    match verdict(report) {
        Verdict::Clean => lines.push("fplint: чисто".to_string()),
        Verdict::Partial => lines.push(format!(
            "fplint: partial (no blocking findings; skipped: {})",
            report.coverage.skipped.join(", ")
        )),
        Verdict::Violations | Verdict::ToolFailure => {}
    }
    lines
}

fn per_principle(findings: &[Finding]) -> String {
    let mut counts: BTreeMap<Principle, usize> = BTreeMap::new();
    for finding in findings {
        *counts.entry(finding.principle).or_insert(0) += 1;
    }
    let parts: Vec<String> = counts.iter().map(|(p, n)| format!("{p}×{n}")).collect();
    parts.join(", ")
}

pub fn deduplicate(report: &mut Report) {
    let mut seen = BTreeSet::new();
    report.errors.retain(|e| seen.insert(e.clone()));
    report.findings.sort();
    report.findings.dedup();
    report.warnings.sort();
    report.warnings.dedup();
}

pub fn render_compact(report: &Report, full: bool) -> String {
    let c = &report.coverage;
    let skipped = if c.skipped.is_empty() {
        String::new()
    } else {
        format!(", skipped={}", c.skipped.join(","))
    };
    format!(
        "{}coverage: {} files, completeness={}{skipped}, scope={}, clippy={}, build_finished={}, metadata={}, git_diff={}\n",
        render(report, full),
        c.files_scanned,
        c.completeness(),
        c.scope_desc,
        c.clippy_ran,
        c.build_finished_ok,
        c.metadata_ok,
        c.git_diff_ok
    )
}

fn coverage_json(c: &Coverage) -> String {
    object!(files_scanned=>c.files_scanned, completeness=>quote(c.completeness()),
        skipped=>array(&c.skipped, |s| quote(s)), clippy_ran=>c.clippy_ran,
        clippy_exit_ok=>c.clippy_exit_ok, build_finished_ok=>c.build_finished_ok,
        metadata_ok=>c.metadata_ok, git_diff_ok=>c.git_diff_ok,
        scope_desc=>quote(&c.scope_desc), raw_clippy_bytes=>c.raw_clippy_bytes,
        rendered_bytes=>c.rendered_bytes)
}

pub fn render_json(r: &Report) -> String {
    let status = match verdict(r) {
        Verdict::ToolFailure => "tool_failure",
        Verdict::Clean => "clean",
        Verdict::Partial => "partial",
        Verdict::Violations => "violations",
    };
    let visible = if r.repair_packet.is_some() {
        r.errors.first().map(std::slice::from_ref).unwrap_or_default()
    } else {
        &r.errors
    };
    let errors = array(
        visible,
        |e| object!(file=>quote(&e.file),line=>e.line,message=>quote(&e.message),rendered=>quote(r.repair_packet.as_deref().unwrap_or(&e.rendered))),
    );
    let findings = array(&r.findings, |f| {
        object!(file=>quote(&f.file),line=>f.line,col=>f.col,rule=>quote(&f.rule),
        principle=>quote(&f.principle.to_string()),hint=>quote(&f.hint),stable_id=>quote(&f.stable_id),severity=>quote(f.severity.label()))
    });
    let warnings = array(
        &r.warnings,
        |w| object!(file=>quote(&w.file),line=>w.line,rule=>quote(&w.rule),message=>quote(&w.message),denied=>w.denied),
    );
    let obligations = array(
        &r.obligations,
        |o| object!(file=>quote(&o.file),line=>o.line,fn_name=>quote(&o.fn_name),kind=>quote(&o.kind)),
    );
    let notices = array(
        &r.notices,
        |n| object!(file=>quote(&n.file),message=>quote(&n.message)),
    );
    let ratio = r
        .coverage
        .raw_clippy_bytes
        .saturating_mul(1000)
        .checked_div(r.coverage.rendered_bytes)
        .unwrap_or(0);
    object!(schema_version=>2, verdict=>quote(status),coverage=>coverage_json(&r.coverage),tool_problems=>array(&r.tool_problems, |s| quote(s)),
        error_count=>r.errors.len(), repair_packet=>r.repair_packet.as_deref().map(quote).unwrap_or_else(||"null".into()),errors=>errors,findings=>findings,warnings=>warnings,notices=>notices,obligations=>obligations,
        compression_ratio=>format!("{}.{:03}",ratio/1000,ratio%1000))
}

pub fn rendered(r: &mut Report, format: &super::args::Format, full: bool) -> String {
    if *format == super::args::Format::Compact {
        let text = render_compact(r, full);
        r.coverage.rendered_bytes = text.len();
        return text;
    }
    // Include the final newline and the decimal width of rendered_bytes itself.
    // At a ratio rounding boundary the encoded length can shrink by one byte.
    r.coverage.rendered_bytes = 0;
    loop {
        let mut text = render_json(r);
        let size = text.len() + 1;
        if size <= r.coverage.rendered_bytes {
            text.extend(std::iter::repeat_n(' ', r.coverage.rendered_bytes - size));
            text.push('\n');
            return text;
        }
        r.coverage.rendered_bytes = size;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(line: usize, principle: Principle) -> Finding {
        Finding {
            file: "src/a.rs".to_string(),
            line,
            col: 1,
            severity: Severity::Error,
            stable_id: stable_id("rule", "src/a.rs", "test"),
            principle,
            rule: "rule".to_string(),
            hint: "что сделать".to_string(),
        }
    }

    #[test]
    fn incomplete_report_and_nonblocking_severities() {
        let mut r = Report {
            findings: vec![finding(1, Principle::P5)],
            ..Report::default()
        };
        for severity in [Severity::Warn, Severity::Advice] {
            r.findings[0].severity = severity;
            assert_eq!(verdict(&r), Verdict::Clean);
        }
        r.findings[0].severity = Severity::Error;
        r.tool_problems.push("partial scan".into());
        assert_eq!(verdict(&r), Verdict::ToolFailure);
    }

    #[test]
    fn order_and_stable_identity() {
        let error = |line| CompileError {
            file: "lib.rs".into(),
            line,
            message: "bad".into(),
            rendered: String::new(),
        };
        let mut r = Report {
            errors: vec![error(3), error(1), error(3)],
            ..Report::default()
        };
        deduplicate(&mut r);
        assert_eq!(r.errors, vec![error(3), error(1)]);
        let before = Finding::source("x", 1, Principle::P1, "r", "hint".into(), &["  todo!()"]);
        let after = Finding::source("x", 2, Principle::P1, "r", "hint".into(), &["", " todo!()"]);
        assert_eq!(before.stable_id, after.stable_id);
    }

    #[test]
    fn empty_report_is_clean() {
        let report = Report::default();
        assert_eq!(verdict(&report), Verdict::Clean);
        assert_eq!(render(&report, false), "fplint: чисто\n");
    }

    #[test]
    fn findings_are_counted_per_principle() {
        let report = Report {
            findings: vec![
                finding(1, Principle::P2),
                finding(2, Principle::P2),
                finding(3, Principle::P5),
            ],
            ..Report::default()
        };
        let text = render(&report, false);
        assert!(text.contains("src/a.rs:1 P2 rule: что сделать"));
        assert!(text.ends_with("fplint: нарушений: 3 (P2×2, P5×1)\n"));
        assert_eq!(verdict(&report), Verdict::Violations);
    }

    #[test]
    fn plain_warning_does_not_block_and_denied_one_does() {
        let warning = |denied: bool| Warning {
            file: "src/a.rs".to_string(),
            line: 4,
            rule: "unused_variables".to_string(),
            message: "unused".to_string(),
            denied,
        };
        let soft = Report {
            warnings: vec![warning(false)],
            ..Report::default()
        };
        assert_eq!(verdict(&soft), Verdict::Clean);
        assert!(render(&soft, false).starts_with("src/a.rs:4 warn unused_variables: unused\n"));
        let hard = Report {
            warnings: vec![warning(true)],
            ..Report::default()
        };
        assert_eq!(verdict(&hard), Verdict::Violations);
        assert!(render(&hard, false).contains("src/a.rs:4 deny unused_variables"));
    }

    #[test]
    fn tool_problem_alone_is_not_a_violation() {
        let report = Report {
            tool_problems: vec!["clippy недоступен".to_string()],
            ..Report::default()
        };
        assert_eq!(verdict(&report), Verdict::ToolFailure);
    }

    #[test]
    fn skipped_checks_mark_partial_and_stay_independent_of_violations() {
        let mut partial = Report::default();
        partial.coverage.skipped = vec!["clippy".into(), "typecheck".into()];
        assert_eq!(verdict(&partial), Verdict::Partial);
        assert_eq!(partial.coverage.completeness(), "partial");
        assert!(render_compact(&partial, false).contains("fplint: partial"));
        assert!(render_compact(&partial, false).contains("skipped=clippy,typecheck"));

        partial.findings.push(finding(1, Principle::P6));
        assert_eq!(verdict(&partial), Verdict::Violations);
        assert_eq!(partial.coverage.completeness(), "partial");
        assert!(render_compact(&partial, false).contains("completeness=partial, skipped=clippy,typecheck"));
    }
}
