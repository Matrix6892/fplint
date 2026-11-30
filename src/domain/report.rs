//! Результат анализа и его текстовое представление.

use std::collections::BTreeMap;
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

/// Нарушение принципа. Порядок полей задаёт сортировку: файл, строка.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub file: String,
    pub line: usize,
    pub principle: Principle,
    pub rule: String,
    pub hint: String,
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

#[derive(Debug, Default)]
pub struct Report {
    pub errors: Vec<CompileError>,
    pub findings: Vec<Finding>,
    pub warnings: Vec<Warning>,
    pub notices: Vec<Notice>,
    pub tool_problems: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    Violations,
    ToolFailure,
}

pub fn verdict(report: &Report) -> Verdict {
    let has_denied = report.warnings.iter().any(|w| w.denied);
    if !report.errors.is_empty() || !report.findings.is_empty() || has_denied {
        Verdict::Violations
    } else if !report.tool_problems.is_empty() {
        Verdict::ToolFailure
    } else {
        Verdict::Clean
    }
}

/// Одна строка на нарушение. Целиком печатается только первая ошибка компиляции:
/// остальные обычно следуют из неё.
pub fn render(report: &Report) -> String {
    let mut lines: Vec<String> = Vec::new();

    if let Some(first) = report.errors.first() {
        lines.push(first.rendered.trim_end().to_string());
        let rest = report.errors.iter().skip(1);
        lines.extend(rest.map(|e| format!("{}:{} error: {}", e.file, e.line, e.message)));
    }
    lines.extend(report.findings.iter().map(|f| {
        format!("{}:{} {} {}: {}", f.file, f.line, f.principle, f.rule, f.hint)
    }));
    lines.extend(report.warnings.iter().map(|w| {
        let level = if w.denied { "deny" } else { "warn" };
        format!("{}:{} {level} {}: {}", w.file, w.line, w.rule, w.message)
    }));
    lines.extend(report.notices.iter().map(|n| format!("{} тесты: {}", n.file, n.message)));
    lines.extend(report.tool_problems.iter().map(|p| format!("fplint: {p}")));
    lines.extend(summary(report));

    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn summary(report: &Report) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    if !report.errors.is_empty() {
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
        lines.push(format!("fplint: lint уровня deny: {denied}. Сборка с ними не проходит."));
    }
    if verdict(report) == Verdict::Clean {
        lines.push("fplint: чисто".to_string());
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

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(line: usize, principle: Principle) -> Finding {
        Finding {
            file: "src/a.rs".to_string(),
            line,
            principle,
            rule: "rule".to_string(),
            hint: "что сделать".to_string(),
        }
    }

    #[test]
    fn empty_report_is_clean() {
        let report = Report::default();
        assert_eq!(verdict(&report), Verdict::Clean);
        assert_eq!(render(&report), "fplint: чисто\n");
    }

    #[test]
    fn findings_are_counted_per_principle() {
        let report = Report {
            findings: vec![finding(1, Principle::P2), finding(2, Principle::P2), finding(3, Principle::P5)],
            ..Report::default()
        };
        let text = render(&report);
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
        let soft = Report { warnings: vec![warning(false)], ..Report::default() };
        assert_eq!(verdict(&soft), Verdict::Clean);
        assert!(render(&soft).starts_with("src/a.rs:4 warn unused_variables: unused\n"));
        let hard = Report { warnings: vec![warning(true)], ..Report::default() };
        assert_eq!(verdict(&hard), Verdict::Violations);
        assert!(render(&hard).contains("src/a.rs:4 deny unused_variables"));
    }

    #[test]
    fn tool_problem_alone_is_not_a_violation() {
        let report = Report { tool_problems: vec!["clippy недоступен".to_string()], ..Report::default() };
        assert_eq!(verdict(&report), Verdict::ToolFailure);
    }
}
