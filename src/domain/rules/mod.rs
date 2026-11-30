//! Собственные правила: то, чего нет в clippy.
//! Модуль разбит на подмодули: `tokens`, `effects`, `validation`, `syntax_checks`.

pub mod effects;
pub mod syntax_checks;
mod tokens;
pub mod validation;

#[cfg(test)]
mod tests;

pub(crate) use tokens::{
    cfg_test_child_files, is_path_sep, item_end, matching_close, production_code,
};

use super::lexer::{lex_full, Comment};
use super::report::{Finding, Principle};

pub const DEFAULT_IO_CRATES: &[&str] = &[
    "tokio",
    "reqwest",
    "hyper",
    "ureq",
    "sqlx",
    "rusqlite",
    "diesel",
    "rand",
    "getrandom",
    "quinn",
    "mio",
    "socket2",
    "async_std",
    "smol",
    "axum",
    "tempfile",
    "fastrand",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Obligation {
    pub file: String,
    pub line: usize,
    pub enclosing_fn_name: Option<String>,
    pub kind: String,
}

#[derive(Debug, Default)]
pub struct RuleOutput {
    /// Includes invalid or unused exceptions and lexical errors for legacy callers.
    pub findings: Vec<Finding>,
    pub obligations: Vec<Obligation>,
    pub unused_allows: Vec<Finding>,
    pub syntax_errors: Vec<super::lexer::LexError>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            pure_names: vec!["domain".into(), "core".into()],
            chain_limit: 4,
            forbidden_io_crates: DEFAULT_IO_CRATES.iter().map(|s| (*s).to_owned()).collect(),
        }
    }
}

pub struct Options {
    /// Имена каталогов (или модулей), код в которых обязан быть чистым.
    pub pure_names: Vec<String>,
    /// Сколько адаптеров допустимо в одной цепочке.
    pub chain_limit: usize,
    /// Запрещённые в чистом ядре внешние I/O-крейты.
    pub forbidden_io_crates: Vec<String>,
}

/// Срабатывание правила до привязки к файлу и учёта исключений.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Hit {
    pub line: usize,
    pub rule: &'static str,
    pub principle: Principle,
    pub hint: String,
}

/// Комментарий `// fplint: allow(правило): причина` на строке нарушения или строкой выше.
struct Allow {
    line: usize,
    rule: String,
    has_reason: bool,
    used: bool,
}

const ALLOW_MARK: &str = "fplint: allow(";

pub fn check(path: &str, src: &str, options: &Options) -> Vec<Finding> {
    check_detailed(path, src, options).findings
}

pub fn check_detailed(path: &str, src: &str, options: &Options) -> RuleOutput {
    check_detailed_with_context(path, src, options, &[], &[])
}

pub(crate) fn check_detailed_with_context(
    path: &str,
    src: &str,
    options: &Options,
    extra_try_from: &[String],
    extra_hits: &[Hit],
) -> RuleOutput {
    let lexed = lex_full(src);
    let (tokens, comments) = production_code(lexed.tokens, lexed.comments);
    let mut allows = allow_directives(&comments);
    let obligations = syntax_checks::obligations_in(path, &tokens);
    let mut hits: Vec<Hit> = Vec::new();
    let pure = is_pure_path(path, &options.pure_names);
    hits.extend(syntax_checks::struct_lifetimes(&tokens));
    hits.extend(syntax_checks::long_chains(&tokens, options.chain_limit));
    hits.extend(syntax_checks::silent_ok_discard(&tokens));
    hits.extend(validation::serde_bypass(&tokens, extra_try_from));
    hits.extend(effects::shared_state(&tokens, pure));
    if pure {
        hits.extend(effects::pure_io(&tokens, &options.forbidden_io_crates));
    }
    hits.extend(extra_hits.iter().cloned());
    hits.sort();
    hits.dedup();
    let mut output = RuleOutput {
        obligations,
        syntax_errors: lexed.errors,
        ..RuleOutput::default()
    };
    let lines: Vec<_> = src.lines().collect();
    let finding = |path: &str, line, principle, rule: &str, hint| {
        Finding::source(path, line, principle, rule, hint, &lines)
    };
    let only_attrs_between = |from: usize, to: usize| -> bool {
        if from >= to {
            return from == to;
        }
        (from + 1..to).all(|ln| {
            lines.get(ln - 1).is_some_and(|text| {
                let t = text.trim();
                t.starts_with("#[") || t.starts_with("///") || t.is_empty()
            })
        })
    };
    for hit in hits {
        let directive = allows.iter_mut().rev().find(|a| {
            a.has_reason && a.rule == hit.rule && only_attrs_between(a.line, hit.line)
        });
        if let Some(allow) = directive {
            allow.used = true;
        } else {
            output
                .findings
                .push(finding(path, hit.line, hit.principle, hit.rule, hit.hint));
        }
    }
    for a in allows.into_iter().filter(|a| !a.used) {
        let f = if a.has_reason {
            let unused = finding(
                path,
                a.line,
                Principle::Exception,
                "unused-allow",
                format!("удали неиспользуемое исключение для {}", a.rule),
            );
            output.unused_allows.push(unused.clone());
            unused
        } else {
            finding(
                path,
                a.line,
                Principle::Exception,
                "allow",
                "укажи правило и содержательную причину после скобки".into(),
            )
        };
        output.findings.push(f);
    }
    for error in &output.syntax_errors {
        output.findings.push(finding(
            path,
            error.line,
            Principle::P1,
            "syntax-error",
            format!("column {}: {}", error.col, error.message),
        ));
    }
    output.findings.sort();
    output
}

fn allow_directives(comments: &[Comment]) -> Vec<Allow> {
    let mut allows = Vec::new();
    for comment in comments.iter().filter(|c| !c.is_doc) {
        let body = comment
            .text
            .strip_prefix("//")
            .or_else(|| {
                comment
                    .text
                    .strip_prefix("/*")
                    .and_then(|s| s.strip_suffix("*/"))
            })
            .unwrap_or("");
        for (offset, line) in body.lines().enumerate() {
            let Some(tail) = line
                .trim()
                .trim_start_matches('*')
                .trim_start()
                .strip_prefix(ALLOW_MARK)
            else {
                continue;
            };
            let (rule, reason) = tail.split_once(')').unwrap_or((tail, ""));
            let reason = reason.trim().strip_prefix(':').unwrap_or("").trim();
            let normalized = reason
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase();
            let meaningful = reason.chars().filter(|c| c.is_alphabetic()).count() >= 4
                && ![
                    "todo",
                    "none",
                    "reason",
                    "fixme",
                    "because",
                    "потом",
                    "test",
                    "тест",
                    "temporary",
                    "так надо",
                ]
                .contains(&normalized.as_str());
            allows.push(Allow {
                line: comment.line + offset,
                rule: rule.into(),
                used: false,
                has_reason: meaningful
                    && !rule.is_empty()
                    && rule.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
            });
        }
    }
    allows
}

/// Absolute inputs are anchored at the innermost Cargo source directory.
/// Callers with a known project root should pass project-relative paths.
pub fn is_pure_path(path: &str, pure_names: &[String]) -> bool {
    let path = path.replace('\\', "/");
    let mut outside = false;
    let absolute = path.starts_with('/') || path.get(1..3) == Some(":/");
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                if parts.pop().is_none() {
                    outside = true;
                }
            }
            value => parts.push(value),
        }
    }
    let start = if absolute || outside {
        let Some(i) = parts.iter().rposition(|p| *p == "src") else {
            return false;
        };
        i + 1
    } else {
        0
    };
    parts.iter().skip(start).any(|p| {
        pure_names
            .iter()
            .any(|n| n == p.strip_suffix(".rs").unwrap_or(p))
    })
}

/// Standalone checklist for consumers that do not need rule findings.
pub fn extract_obligations(file: &str, src: &str) -> Vec<Obligation> {
    let lexed = lex_full(src);
    let (tokens, _) = production_code(lexed.tokens, Vec::new());
    syntax_checks::obligations_in(file, &tokens)
}
