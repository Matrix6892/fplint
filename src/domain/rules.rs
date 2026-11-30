//! Собственные правила: то, чего нет в clippy.
//! Работают по токенам одного файла, тестовый код пропускают.

use super::lexer::{lex_full, Comment, Token};
use super::report::{Finding, Principle};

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
        }
    }
}

pub struct Options {
    /// Имена каталогов (или модулей), код в которых обязан быть чистым.
    pub pure_names: Vec<String>,
    /// Сколько адаптеров допустимо в одной цепочке.
    pub chain_limit: usize,
}

/// Срабатывание правила до привязки к файлу и учёта исключений.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Hit {
    line: usize,
    rule: &'static str,
    principle: Principle,
    hint: String,
}

/// Комментарий `// fplint: allow(правило): причина` на строке нарушения или строкой выше.
struct Allow {
    line: usize,
    rule: String,
    has_reason: bool,
    used: bool,
}

const ALLOW_MARK: &str = "fplint: allow(";

const ADAPTERS: &[&str] = &[
    "map",
    "filter",
    "filter_map",
    "flat_map",
    "flatten",
    "fold",
    "scan",
    "zip",
    "chain",
    "enumerate",
    "skip",
    "take",
    "skip_while",
    "take_while",
    "map_while",
    "rev",
    "inspect",
    "step_by",
    "cloned",
    "copied",
    "peekable",
    "and_then",
    "or_else",
    "map_err",
    "map_or",
    "map_or_else",
    "ok_or_else",
    "unwrap_or_else",
    "then",
];

const IO_STD_MODULES: &[&str] = &["fs", "net", "env", "process"];
const IO_CRATES: &[&str] = &[
    "tokio",
    "reqwest",
    "hyper",
    "ureq",
    "sqlx",
    "rusqlite",
    "diesel",
    "rand",
    "getrandom",
];
const CLOCKS: &[&str] = &["SystemTime", "Instant", "Utc", "Local", "OffsetDateTime"];
const PRINT_MACROS: &[&str] = &["println", "eprintln", "print", "eprint", "dbg"];

pub fn check(path: &str, src: &str, options: &Options) -> Vec<Finding> {
    check_detailed(path, src, options).findings
}

pub fn check_detailed(path: &str, src: &str, options: &Options) -> RuleOutput {
    let lexed = lex_full(src);
    let (tokens, comments) = production_code(lexed.tokens, lexed.comments);
    let mut allows = allow_directives(&comments);
    let obligations = obligations_in(path, &tokens);
    let mut hits: Vec<Hit> = Vec::new();
    hits.extend(struct_lifetimes(&tokens));
    hits.extend(long_chains(&tokens, options.chain_limit));
    hits.extend(serde_bypass(&tokens));
    if is_pure_path(path, &options.pure_names) {
        hits.extend(pure_io(&tokens));
    }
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
    for hit in hits {
        let directive = allows.iter_mut().rev().find(|a| {
            a.has_reason && a.rule == hit.rule && (a.line == hit.line || a.line + 1 == hit.line)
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

// ---------- общие помощники по токенам ----------

fn is_path_sep<S: AsRef<str>>(tokens: &[Token<S>], at: usize) -> bool {
    let colon = |index: usize| tokens.get(index).is_some_and(|t| t.is_punct(':'));
    colon(at) && colon(at + 1)
}

/// Индекс скобки, закрывающей ту, что стоит на позиции `open`. Для `<` стрелка `->` не считается.
fn matching_close<S: AsRef<str>>(tokens: &[Token<S>], open: usize) -> usize {
    tokens.get(open).map_or(open, |t| {
        open.saturating_add(t.close_distance)
            .min(tokens.len().saturating_sub(1))
    })
}

// Relative distances keep slice-local lookups valid for nested attribute predicates.
fn index_closes<S: AsRef<str>>(tokens: &mut [Token<S>]) {
    let mut stacks: [Vec<usize>; 4] = Default::default();
    for i in 0..tokens.len() {
        let (group, opening) = match tokens[i].punct() {
            Some('(') => (0, true),
            Some(')') => (0, false),
            Some('[') => (1, true),
            Some(']') => (1, false),
            Some('{') => (2, true),
            Some('}') => (2, false),
            Some('<') => (3, true),
            Some('>') if i == 0 || !tokens[i - 1].is_punct('-') => (3, false),
            _ => continue,
        };
        if opening {
            tokens[i].close_distance = tokens.len() - 1 - i;
            stacks[group].push(i);
        } else if let Some(open) = stacks[group].pop() {
            tokens[open].close_distance = i - open;
        }
    }
}

fn test_attribute<S: AsRef<str>>(tokens: &[Token<S>]) -> bool {
    let names: Vec<_> = tokens.iter().filter_map(Token::ident).collect();
    if tokens.len() == 1 {
        return matches!(names.as_slice(), ["test"] | ["rstest"]);
    }
    if tokens.len() == 4 && is_path_sep(tokens, 1) {
        return matches!(
            names.as_slice(),
            ["tokio" | "async_std" | "actix_rt", "test"]
        );
    }
    tokens.first().is_some_and(|t| t.is_ident("cfg"))
        && tokens
            .get(2..tokens.len().saturating_sub(1))
            .is_some_and(requires_test)
}

fn requires_test<S: AsRef<str>>(predicate: &[Token<S>]) -> bool {
    if predicate.len() == 1 {
        return predicate.first().is_some_and(|t| t.is_ident("test"));
    }
    if !predicate.first().is_some_and(|t| t.is_ident("all")) {
        return false;
    }
    let body = predicate
        .get(2..predicate.len().saturating_sub(1))
        .unwrap_or(&[]);
    let mut depth = 0usize;
    let terms = body.split(|t| match t.punct() {
        Some('(') => {
            depth += 1;
            false
        }
        Some(')') => {
            depth = depth.saturating_sub(1);
            false
        }
        Some(',') => depth == 0,
        _ => false,
    });
    terms.into_iter().any(requires_test)
}

/// Remove test items and quoted macro input together with their suppressions.
pub(crate) fn production_code<'a, S: AsRef<str>>(
    mut tokens: Vec<Token<S>>,
    mut comments: Vec<Comment<'a>>,
) -> (Vec<Token<S>>, Vec<Comment<'a>>) {
    index_closes(&mut tokens);
    let mut skip = 0;
    let mut scope_depth = 0usize;
    let mut excluded = Vec::new();
    let mut mask = vec![true; tokens.len()];
    for (i, t) in tokens.iter().enumerate() {
        if i < skip {
            continue;
        }
        let inner = tokens.get(i + 1).is_some_and(|t| t.is_punct('!'));
        let bracket = i + 1 + usize::from(inner);
        if t.is_punct('#') && tokens.get(bracket).is_some_and(|t| t.is_punct('[')) {
            let end = matching_close(&tokens, bracket);
            if test_attribute(tokens.get(bracket + 1..end).unwrap_or(&[])) {
                if inner && scope_depth == 0 {
                    return (Vec::new(), Vec::new());
                }
                skip = if inner {
                    scope_end(&tokens, i)
                } else {
                    item_end(&tokens, end + 1)
                };
            }
        }
        if t.is_ident("stringify")
            && inner
            && tokens
                .get(i + 2)
                .is_some_and(|t| matches!(t.punct(), Some('(' | '[' | '{')))
        {
            skip = matching_close(&tokens, i + 2) + 1;
        }
        if i < skip {
            if let Some(last) = tokens.get(skip - 1) {
                mask[i..skip].fill(false);
                excluded.push(((t.line, t.col), (last.line, last.col)));
            }
        } else {
            if t.is_punct('{') {
                scope_depth += 1;
            } else if t.is_punct('}') {
                scope_depth = scope_depth.saturating_sub(1);
            }
        }
    }
    if excluded.is_empty() {
        return (tokens, comments);
    }
    let mut ranges = excluded.into_iter().peekable();
    comments.retain(|c| {
        let pos = (c.line, c.col);
        while ranges.peek().is_some_and(|(_, end)| *end < pos) {
            ranges.next();
        }
        ranges.peek().is_none_or(|(start, _)| pos < *start)
    });
    let mut keep = mask.into_iter();
    tokens.retain(|_| keep.next().unwrap_or(false));
    index_closes(&mut tokens);
    (tokens, comments)
}

fn scope_end<S: AsRef<str>>(tokens: &[Token<S>], mut i: usize) -> usize {
    while let Some(t) = tokens.get(i) {
        if t.is_punct('}') {
            break;
        }
        if t.is_punct('{') {
            i = matching_close(tokens, i);
        }
        i += 1;
    }
    i
}

fn item_end<S: AsRef<str>>(tokens: &[Token<S>], from: usize) -> usize {
    let mut i = from;
    while let Some(t) = tokens.get(i) {
        match t.punct() {
            Some('{') => return matching_close(tokens, i) + 1,
            Some(';') => return i + 1,
            Some('(' | '[') => i = matching_close(tokens, i) + 1,
            _ => i += 1,
        }
    }
    tokens.len()
}

/// Standalone checklist for consumers that do not need rule findings.
pub fn extract_obligations(file: &str, src: &str) -> Vec<Obligation> {
    let lexed = lex_full(src);
    let (tokens, _) = production_code(lexed.tokens, Vec::new());
    obligations_in(file, &tokens)
}

fn obligations_in<S: AsRef<str>>(file: &str, tokens: &[Token<S>]) -> Vec<Obligation> {
    let mut result = Vec::new();
    let mut functions = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        while functions.last().is_some_and(|(end, _)| i >= *end) {
            functions.pop();
        }
        if t.is_ident("fn") {
            if let Some(name) = tokens.get(i + 1).and_then(Token::ident) {
                functions.push((item_end(tokens, i + 2), name));
            }
        }
        if matches!(t.ident(), Some("todo" | "unimplemented"))
            && tokens.get(i + 1).is_some_and(|n| n.is_punct('!'))
            && tokens
                .get(i + 2)
                .is_some_and(|n| matches!(n.punct(), Some('(' | '[' | '{')))
        {
            result.push(Obligation {
                file: file.into(),
                line: t.line,
                enclosing_fn_name: functions.last().map(|(_, n)| (*n).to_owned()),
                kind: t.ident().unwrap_or("").into(),
            });
        }
    }
    result
}

// ---------- P5: структура хранит заимствование ----------

fn struct_lifetimes<S: AsRef<str>>(tokens: &[Token<S>]) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let is_type_item = token.is_ident("struct") || token.is_ident("enum");
        let has_generics = tokens.get(index + 2).is_some_and(|t| t.is_punct('<'));
        if !(is_type_item && has_generics) {
            continue;
        }
        let close = matching_close(tokens, index + 2);
        let generics = tokens.get(index + 2..close).unwrap_or(&[]);
        // Only declarations of lifetime parameters. Bounds and static fields do not qualify.
        if lifetime_parameter(generics) {
            hits.push(Hit {
                line: token.line,
                rule: "struct-lifetime",
                principle: Principle::P5,
                hint: "если это локальное представление входного буфера, оставь заимствование с // fplint: allow(struct-lifetime): …; иначе владей данными на границе".to_string(),
            });
        }
    }
    hits
}

fn lifetime_parameter<S: AsRef<str>>(generics: &[Token<S>]) -> bool {
    let mut depth = 0usize;
    let mut first = false;
    for t in generics {
        if depth == 1 && first && t.is_lifetime() {
            return true;
        }
        first = matches!(t.punct(), Some('<' | ','));
        match t.punct() {
            Some('<' | '(' | '[' | '{') => depth += 1,
            Some('>' | ')' | ']' | '}') => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

// ---------- P7: длинная цепочка адаптеров ----------

/// Вызов метода `.name(` или `.name::<T>(` на позиции `at`: имя и индекс открывающей скобки.
fn method_call_at<S: AsRef<str>>(tokens: &[Token<S>], at: usize) -> Option<(&str, usize)> {
    if !tokens.get(at)?.is_punct('.') {
        return None;
    }
    let name = tokens.get(at + 1)?.ident()?;
    let has_turbofish =
        is_path_sep(tokens, at + 2) && tokens.get(at + 4).is_some_and(|t| t.is_punct('<'));
    let paren = if has_turbofish {
        matching_close(tokens, at + 4) + 1
    } else {
        at + 2
    };
    tokens.get(paren)?.is_punct('(').then_some((name, paren))
}

/// Счётчик адаптеров ведётся отдельно для каждого уровня вложенности скобок.
fn long_chains<S: AsRef<str>>(tokens: &[Token<S>], limit: usize) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    let mut counts: Vec<usize> = vec![0];
    let mut groups = Vec::new();
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        if let Some((name, paren)) = method_call_at(tokens, at) {
            let count = counts.last_mut();
            if let (Some(count), true) = (count, ADAPTERS.contains(&name)) {
                let within = *count <= limit;
                *count += 1;
                if within && *count > limit {
                    hits.push(Hit {
                        line: token.line,
                        rule: "long-chain",
                        principle: Principle::P7,
                        hint: format!(
                            "в цепочке больше {limit} адаптеров → именованные стадии или `for`"
                        ),
                    });
                }
            }
            at = paren;
            continue;
        }
        match token.punct() {
            Some('(' | '[' | '{') => {
                let prev = at.checked_sub(1).and_then(|i| tokens.get(i));
                let grouped = token.is_punct('(')
                    && !prev.is_some_and(|t| {
                        t.ident().is_some_and(|s| s != "return")
                            || matches!(t.punct(), Some(')' | ']' | '>'))
                    });
                groups.push(grouped);
                counts.push(0);
            }
            Some(')' | ']' | '}') => {
                let inner = counts.last().copied().unwrap_or(0);
                close_level(&mut counts, token.is_punct('}'));
                if groups.pop() == Some(true) {
                    if let Some(outer) = counts.last_mut() {
                        *outer = inner;
                    }
                }
            }
            Some('.' | '?') | None => {}
            Some(_) => reset_top(&mut counts),
        }
        at += 1;
    }
    hits
}

fn reset_top(counts: &mut [usize]) {
    if let Some(count) = counts.last_mut() {
        *count = 0;
    }
}

/// После `}` цепочка считается законченной: блок завершает оператор.
fn close_level(counts: &mut Vec<usize>, ends_chain: bool) {
    if counts.len() > 1 {
        counts.pop();
    }
    if ends_chain {
        reset_top(counts);
    }
}

// ---------- P3: десериализация в обход проверяющего конструктора ----------

fn serde_bypass<S: AsRef<str>>(tokens: &[Token<S>]) -> Vec<Hit> {
    let checked = try_from_targets(tokens);
    let mut fields = Vec::new();
    for (i, _) in tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| t.is_ident("struct"))
    {
        let Some(name) = tokens
            .get(i + 1)
            .and_then(Token::ident)
            .filter(|n| checked.contains(n))
        else {
            continue;
        };
        for f in public_fields(tokens, i + 2) {
            fields.push(Hit {
                line: f.line,
                rule: "public-validated-field",
                principle: Principle::P3,
                hint: format!(
                    "публичное поле позволяет создать {name} в обход TryFrom → закрой поле"
                ),
            });
        }
    }
    derived_without_try_from(tokens)
        .into_iter()
        .filter(|(name, _)| checked.contains(name))
        .map(|(name, line)| Hit {
            line,
            rule: "serde-bypass",
            principle: Principle::P3,
            hint: format!(
                "`Deserialize` создаёт `{name}` в обход `TryFrom` → `#[serde(try_from = \"…\")]`"
            ),
        })
        .chain(fields)
        .collect()
}

/// Inspect the visibility token at the start of each field, after attributes.
fn public_fields<S: AsRef<str>>(tokens: &[Token<S>], mut at: usize) -> Vec<&Token<S>> {
    if tokens.get(at).is_some_and(|t| t.is_punct('<')) {
        at = matching_close(tokens, at) + 1;
    }
    if tokens.get(at).is_some_and(|t| t.is_ident("where")) {
        while let Some(t) = tokens.get(at) {
            if matches!(t.punct(), Some('{' | ';')) {
                break;
            }
            if matches!(t.punct(), Some('<' | '(' | '[')) {
                at = matching_close(tokens, at);
            }
            at += 1;
        }
    }
    if !tokens
        .get(at)
        .is_some_and(|t| matches!(t.punct(), Some('{' | '(')))
    {
        return Vec::new();
    }
    let end = matching_close(tokens, at);
    at += 1;
    let mut start = true;
    let mut found = Vec::new();
    while at < end {
        let Some(t) = tokens.get(at) else {
            break;
        };
        if start && t.is_punct('#') && tokens.get(at + 1).is_some_and(|t| t.is_punct('[')) {
            at = matching_close(tokens, at + 1) + 1;
            continue;
        }
        if start && t.is_ident("pub") {
            let restricted = tokens.get(at + 1).is_some_and(|n| n.is_punct('('))
                && tokens
                    .get(at + 2)
                    .is_some_and(|v| matches!(v.ident(), Some("crate" | "self" | "in" | "super")))
                && !is_path_sep(tokens, at + 3);
            if !restricted {
                found.push(t);
            }
        }
        start = t.is_punct(',');
        if matches!(t.punct(), Some('<' | '(' | '[' | '{')) {
            at = matching_close(tokens, at);
        }
        at += 1;
    }
    found
}

/// Имена типов, для которых в файле есть `impl TryFrom<…> for Имя`.
fn try_from_targets<S: AsRef<str>>(tokens: &[Token<S>]) -> Vec<&str> {
    let mut targets: Vec<&str> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let has_generics = tokens.get(index + 1).is_some_and(|t| t.is_punct('<'));
        if !(token.is_ident("TryFrom") && has_generics) {
            continue;
        }
        let after = matching_close(tokens, index + 1) + 1;
        if !tokens.get(after).is_some_and(|t| t.is_ident("for")) {
            continue;
        }
        let path = tokens
            .iter()
            .skip(after + 1)
            .take_while(|t| !t.is_ident("where") && (t.ident().is_some() || t.is_punct(':')));
        if let Some(name) = path.filter_map(Token::ident).last() {
            targets.push(name);
        }
    }
    targets
}

/// Структуры с `derive(Deserialize)` без `#[serde(try_from = …)]`: имя и строка.
fn derived_without_try_from<S: AsRef<str>>(tokens: &[Token<S>]) -> Vec<(&str, usize)> {
    let mut found: Vec<(&str, usize)> = Vec::new();
    let mut attrs: Vec<&[Token<S>]> = Vec::new();
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        let opens_attr = token.is_punct('#') && tokens.get(at + 1).is_some_and(|t| t.is_punct('['));
        if opens_attr {
            let close = matching_close(tokens, at + 1);
            attrs.push(tokens.get(at + 2..close).unwrap_or(&[]));
            at = close + 1;
            continue;
        }
        if token.is_ident("struct") || token.is_ident("enum") {
            let derives = attr_mentions(&attrs, "derive", "Deserialize");
            let converts = attr_mentions(&attrs, "serde", "try_from");
            if let (Some(name), true, false) =
                (tokens.get(at + 1).and_then(Token::ident), derives, converts)
            {
                found.push((name, token.line));
            }
        }
        // Атрибуты относятся к ближайшему элементу: за его пределами они сбрасываются.
        if matches!(token.punct(), Some(';' | '{' | '}' | ',')) {
            attrs.clear();
        }
        at += 1;
    }
    found
}

fn attr_mentions<S: AsRef<str>>(attrs: &[&[Token<S>]], attr_name: &str, word: &str) -> bool {
    attrs.iter().any(|attr| {
        let is_named = attr.first().is_some_and(|t| t.is_ident(attr_name));
        (is_named || attr.first().is_some_and(|t| t.is_ident("cfg_attr")))
            && attr.iter().enumerate().any(|(i, t)| {
                t.is_ident(attr_name)
                    && attr.get(i + 1).is_some_and(|n| n.is_punct('('))
                    && attr
                        .get(i + 2..matching_close(attr, i + 1))
                        .is_some_and(|args| args.iter().any(|t| t.is_ident(word)))
            })
    })
}

// ---------- P6: ввод-вывод в чистом коде ----------

fn pure_io<S: AsRef<str>>(tokens: &[Token<S>]) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let Some(name) = token.ident() else {
            continue;
        };
        for effect in effects_at(tokens, index, name) {
            hits.push(Hit {
                line: token.line,
                rule: "pure-io",
                principle: Principle::P6,
                hint: format!("`{effect}` в чистом коде → получи данные аргументом, эффект исполни в вызывающем коде"),
            });
        }
    }
    hits
}

/// Эффекты, на которые указывает идентификатор `name` на позиции `at`.
fn effects_at<S: AsRef<str>>(tokens: &[Token<S>], at: usize, name: &str) -> Vec<String> {
    let next_ident = |offset: usize| tokens.get(at + offset).and_then(Token::ident);
    let followed_by_path = is_path_sep(tokens, at + 1);
    let after_separator = at >= 2 && is_path_sep(tokens, at - 2);
    let is_path_root = !after_separator
        && !at
            .checked_sub(1)
            .and_then(|i| tokens.get(i))
            .is_some_and(|t| t.is_punct('.'));

    let absolute = after_separator
        && !at
            .checked_sub(3)
            .and_then(|i| tokens.get(i))
            .is_some_and(|t| {
                t.ident()
                    .is_some_and(|s| !matches!(s, "use" | "return" | "in" | "as"))
                    || matches!(t.punct(), Some('>' | ')' | ']'))
            });
    if name == "std" && followed_by_path && (is_path_root || absolute) {
        return std_effects(tokens, at + 3);
    }
    if IO_CRATES.contains(&name) && followed_by_path && (is_path_root || absolute) {
        return vec![name.to_string()];
    }
    if CLOCKS.contains(&name)
        && followed_by_path
        && matches!(
            next_ident(3),
            Some("now" | "now_utc" | "now_local" | "today" | "today_utc")
        )
    {
        return vec![format!("{name}::now")];
    }
    if PRINT_MACROS.contains(&name) && tokens.get(at + 1).is_some_and(|t| t.is_punct('!')) {
        return vec![format!("{name}!")];
    }
    Vec::new()
}

/// `at` — позиция после `std::`: либо имя модуля, либо группа `{fs, env}`.
fn std_effects<S: AsRef<str>>(tokens: &[Token<S>], at: usize) -> Vec<String> {
    let Some(first) = tokens.get(at) else {
        return Vec::new();
    };
    if let Some(module) = first.ident() {
        if member_effect(tokens, at + 3, module) {
            return vec![format!("std::{module}")];
        }
        return Vec::new();
    }
    if !first.is_punct('{') {
        return Vec::new();
    }
    group_members(tokens, at)
        .into_iter()
        .flat_map(|i| std_effects(tokens, i))
        .collect()
}

fn group_members<S: AsRef<str>>(tokens: &[Token<S>], open: usize) -> Vec<usize> {
    let end = matching_close(tokens, open);
    let mut at = open + 1;
    let mut members = Vec::new();
    let mut start = true;
    while at < end {
        let Some(t) = tokens.get(at) else { break };
        if start {
            members.push(at);
        }
        if t.is_punct('{') {
            at = matching_close(tokens, at);
        }
        start = t.is_punct(',');
        at += 1;
    }
    members
}

fn member_effect<S: AsRef<str>>(tokens: &[Token<S>], at: usize, module: &str) -> bool {
    let member = tokens.get(at);
    if member.is_some_and(|t| t.is_punct('{')) && at >= 2 && is_path_sep(tokens, at - 2) {
        return group_members(tokens, at)
            .into_iter()
            .any(|i| member_effect(tokens, i, module));
    }
    let name = member.and_then(Token::ident);
    match module {
        "net" => !matches!(
            name,
            Some(
                "IpAddr" | "Ipv4Addr" | "Ipv6Addr" | "SocketAddr" | "SocketAddrV4" | "SocketAddrV6"
            )
        ),
        "process" => !matches!(name, Some("ExitCode" | "ExitStatus")),
        "io" => matches!(name, Some("stdin" | "stdout" | "stderr")),
        "thread" => name == Some("sleep"),
        _ => IO_STD_MODULES.contains(&module),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        Options {
            pure_names: vec!["domain".to_string()],
            chain_limit: 4,
        }
    }

    fn rules(path: &str, src: &str) -> Vec<(usize, String)> {
        check(path, src, &options())
            .into_iter()
            .map(|f| (f.line, f.rule))
            .collect()
    }

    #[test]
    fn struct_with_lifetime_is_flagged_and_owned_is_not() {
        let src = "struct View<'a> { text: &'a str }\nstruct Owned<T> { text: T }\nfn f<'a>(x: &'a str) {}";
        assert_eq!(
            rules("src/a.rs", src),
            vec![(1, "struct-lifetime".to_string())]
        );
    }

    #[test]
    fn allow_with_reason_suppresses_and_without_reason_is_reported() {
        let ok = "// fplint: allow(struct-lifetime): разбор без копирования, измерено\nstruct View<'a> { text: &'a str }";
        assert_eq!(rules("src/a.rs", ok), vec![]);
        let bad = "// fplint: allow(struct-lifetime)\nstruct View<'a> { text: &'a str }";
        assert_eq!(
            rules("src/a.rs", bad),
            vec![(1, "allow".to_string()), (2, "struct-lifetime".to_string())]
        );
    }

    #[test]
    fn five_adapters_are_a_long_chain_and_four_are_not() {
        let four =
            "fn f(v: Vec<u8>) -> Vec<u8> { v.iter().map(a).filter(b).map(c).take(3).collect() }";
        assert_eq!(rules("src/a.rs", four), vec![]);
        let five = "fn f(v: Vec<u8>) -> Vec<u8> {\n v.iter().map(a).filter(b).map(c).take(3)\n .rev().collect::<Vec<u8>>() }";
        assert_eq!(rules("src/a.rs", five), vec![(3, "long-chain".to_string())]);
    }

    #[test]
    fn separate_statements_and_nested_closures_do_not_add_up() {
        let src = "fn f() {\n let a = x.iter().map(p).filter(q).collect();\n let b = y.iter().map(|i| i.iter().map(r).filter(s).count()).filter(t).collect();\n}";
        assert_eq!(rules("src/a.rs", src), vec![]);
    }

    #[test]
    fn builder_calls_are_not_adapters() {
        let src =
            "fn f() { Command::new(x).arg(a).arg(b).arg(c).arg(d).arg(e).env(k, v).spawn(); }";
        assert_eq!(rules("src/a.rs", src), vec![]);
    }

    #[test]
    fn derive_deserialize_next_to_try_from_bypasses_the_check() {
        let bad = "#[derive(Debug, Deserialize)]\npub struct Email(String);\nimpl TryFrom<String> for Email { type Error = E; }";
        assert_eq!(
            rules("src/a.rs", bad),
            vec![(2, "serde-bypass".to_string())]
        );
        let good = "#[derive(Deserialize)]\n#[serde(try_from = \"String\")]\npub struct Email(String);\nimpl TryFrom<String> for Email {}";
        assert_eq!(rules("src/a.rs", good), vec![]);
        let plain = "#[derive(Deserialize)]\npub struct Dto { a: u8 }";
        assert_eq!(rules("src/a.rs", plain), vec![]);
    }

    #[test]
    fn field_attribute_does_not_leak_to_the_next_struct() {
        let src = "struct A {\n #[serde(try_from = \"X\")]\n f: F,\n}\n#[derive(Deserialize)]\nstruct B(String);\nimpl TryFrom<String> for B {}";
        assert_eq!(
            rules("src/a.rs", src),
            vec![(6, "serde-bypass".to_string())]
        );
    }

    #[test]
    fn io_is_flagged_only_in_pure_paths() {
        let src = "use std::{collections::HashMap, fs, env};\nfn f() { let t = SystemTime::now(); println!(\"x\"); tokio::spawn(g); }";
        let expected = [(1, "pure-io".to_string()), (2, "pure-io".to_string())];
        let lines: Vec<(usize, String)> = rules("src/domain/price.rs", src);
        assert_eq!(lines.iter().filter(|hit| hit.0 == 1).count(), 2);
        assert_eq!(lines.iter().filter(|hit| hit.0 == 2).count(), 3);
        assert!(expected.iter().all(|hit| lines.contains(hit)));
        assert_eq!(rules("src/shell/io.rs", src), vec![]);
        assert_eq!(
            rules("src/domain.rs", "fn f() { std::fs::read(p); }"),
            vec![(1, "pure-io".to_string())]
        );
    }

    #[test]
    fn pure_code_may_name_time_types_and_use_other_std_modules() {
        let src = "use std::time::{Duration, SystemTime};\nuse std::collections::BTreeMap;\nfn f(now: SystemTime, s: &str) -> usize { s.rand::<u8>(); format!(\"{now:?}\").len() }";
        assert_eq!(rules("src/domain/a.rs", src), vec![]);
    }

    #[test]
    fn test_code_is_skipped() {
        let src = "fn f() {}\n#[cfg(test)]\nmod tests {\n struct V<'a>(&'a str);\n #[test]\n fn t() { std::fs::read(p); }\n}\n#[test]\nfn top() { println!(\"x\"); }\nstruct W<'a>(&'a str);";
        assert_eq!(
            rules("src/domain/a.rs", src),
            vec![(10, "struct-lifetime".to_string())]
        );
    }
    #[test]
    fn array_semicolon_does_not_end_a_test_item() {
        assert_eq!(
            rules(
                "domain.rs",
                "#[cfg(test)] fn t(_: [u8;4]) { dbg!(0); }\nfn real(){dbg!(0);}"
            )
            .len(),
            1
        );
    }

    #[test]
    fn test_framework_and_conjunctive_attributes_exclude_only_the_item() {
        for attr in [
            "cfg(all(unix,test))",
            "cfg(all(all(test),unix))",
            "test",
            "tokio::test",
            "async_std::test",
            "actix_rt::test",
            "rstest",
        ] {
            let src = format!("#[{attr}] async fn helper() {{dbg!(0);}}\nfn real(){{ dbg!(1); }}");
            assert_eq!(rules("domain.rs", &src), [(2, "pure-io".into())], "{attr}");
        }
        for attr in [
            "cfg(not(test))",
            "cfg(any(test, unix))",
            "cfg(all(unix,not(test)))",
        ] {
            assert_eq!(
                rules("domain.rs", &format!("#[{attr}] fn f(){{dbg!(1);}}")).len(),
                1
            );
        }
    }

    #[test]
    fn inner_cfg_test_covers_the_containing_scope() {
        assert!(rules(
            "domain.rs",
            "//! test crate\n#![cfg(test)]\nfn f(){dbg!(1);}"
        )
        .is_empty());
        assert_eq!(
            rules(
                "domain.rs",
                "mod a {#![cfg(test)] fn f(){dbg!(0);}}\nfn real(){dbg!(0);}"
            ),
            [(2, "pure-io".into())]
        );
    }

    #[test]
    fn strings_cannot_grant_exceptions() {
        let src = "let s=\"fplint: allow(pure-io): test fixture\";\ndbg!(1);";
        assert_eq!(rules("domain.rs", src), [(2, "pure-io".into())]);
    }

    #[test]
    fn malformed_and_placeholder_exceptions_are_diagnostics() {
        for tail in [
            "(pure-io",
            "(pure-io):",
            "(pure-io): ...",
            "(pure-io): todo",
        ] {
            let src = format!("// fplint: allow{tail}\ndbg!(1);");
            assert_eq!(
                rules("domain.rs", &src),
                [(1, "allow".into()), (2, "pure-io".into())]
            );
        }
    }

    #[test]
    fn unused_allows_are_located_even_in_multiline_comments() {
        let src = "/*\n * fplint: allow(pure-io): delegated logging\n */";
        let out = check_detailed("domain.rs", src, &options());
        assert_eq!(out.unused_allows.len(), 1);
        assert_eq!(out.findings[0].line, 2);
        assert_eq!(out.findings[0].rule, "unused-allow");
    }

    #[test]
    fn conditional_deserialize_on_enum_and_where_clause_target() {
        let src="#[cfg_attr(feature=\"serde\",derive(serde::Deserialize))]\nenum Email{A}\nimpl TryFrom<Input> for Email where Input: Bound {}";
        assert_eq!(rules("src/a.rs", src), [(2, "serde-bypass".into())]);
    }

    #[test]
    fn tuple_and_named_public_fields_bypass_validation() {
        for field in ["(pub String);", "{ pub value:u16 }"] {
            assert_eq!(
                rules(
                    "src/a.rs",
                    &format!("pub struct Port{field}\nimpl TryFrom<X> for Port {{}}")
                ),
                [(1, "public-validated-field".into())]
            );
        }
        assert!(rules(
            "src/a.rs",
            "struct Port(pub(crate) u16); impl TryFrom<X> for Port {}"
        )
        .is_empty());
    }

    #[test]
    fn bounds_and_static_fields_are_outside_lifetime_parameter_contract() {
        for src in [
            "struct A<T:'static>(T);",
            "struct A(&'static str);",
            "struct A<T: Trait<X,Y>>(T);",
        ] {
            assert!(rules("src/a.rs", src).is_empty());
        }
        assert_eq!(
            rules("src/a.rs", "enum V<'a>{Text(&'a str)}"),
            [(1, "struct-lifetime".into())]
        );
    }

    #[test]
    fn pure_paths_ignore_directories_above_cargo_source_root() {
        let names = Options::default().pure_names;
        for p in [
            "/home/user/core/my-app/src/main.rs",
            r"C:\core\app\src\main.rs",
            "../core/app/src/main.rs",
            "./src/core/../main.rs",
        ] {
            assert!(!is_pure_path(p, &names), "{p}");
        }
        for p in [
            "/core/app/src/domain/a.rs",
            "./src/domain.rs",
            "domain/a.rs",
        ] {
            assert!(is_pure_path(p, &names), "{p}");
        }
    }

    #[test]
    fn std_effects_and_absolute_crates() {
        for expr in [
            "::reqwest::get(url)",
            "std::io::stdin()",
            "dbg!(x)",
            "std::thread::sleep(d)",
        ] {
            assert_eq!(rules("domain.rs", expr).len(), 1, "{expr}");
        }
    }

    #[test]
    fn pure_value_types_in_direct_and_grouped_imports() {
        for ty in [
            "IpAddr",
            "Ipv4Addr",
            "Ipv6Addr",
            "SocketAddr",
            "SocketAddrV4",
            "SocketAddrV6",
        ] {
            assert!(rules("domain.rs", &format!("use std::net::{ty};")).is_empty());
        }
        assert!(rules(
            "domain.rs",
            "use std::{process::{ExitCode,ExitStatus},net::IpAddr};"
        )
        .is_empty());
        assert_eq!(
            rules("domain.rs", "use std::net::{IpAddr,TcpStream};").len(),
            1
        );
    }

    #[test]
    fn exact_clock_names_only() {
        assert!(rules("domain.rs", "Local::nowhere()").is_empty());
        for method in ["now", "now_utc", "now_local", "today", "today_utc"] {
            assert_eq!(rules("domain.rs", &format!("Local::{method}()")).len(), 1);
        }
    }

    #[test]
    fn stringify_payload_is_inert() {
        let src = "stringify!({dbg!(std::fs::read(p));todo!()});\ndbg!(1);";
        assert_eq!(rules("domain.rs", src), [(2, "pure-io".into())]);
        assert!(check_detailed("domain.rs", src, &options())
            .obligations
            .is_empty());
    }

    #[test]
    fn parenthesized_receiver_continues_the_chain_without_counting_arguments() {
        let src = "((it.map(a).map(b))).map(c).map(d).map(e).map(f)";
        assert_eq!(rules("src/a.rs", src).len(), 1);
        assert!(rules("src/a.rs", "f(it.map(a).map(b)).map(c).map(d).map(e)").is_empty());
    }

    #[test]
    fn unbounded_chain_limit_never_overflows() {
        let opts = Options {
            chain_limit: usize::MAX,
            ..Options::default()
        };
        assert!(check("src/a.rs", "it.map(f)", &opts).is_empty());
    }

    #[test]
    fn obligations_track_nested_functions_and_skip_test_items() {
        let src="fn outer(){\n fn inner(){todo!()}\n unimplemented!(\"implement\") }\n#[test] fn t(){todo!()}";
        let out = check_detailed("x.rs", src, &options());
        assert_eq!(extract_obligations("x.rs", src), out.obligations);
        let names: Vec<_> = out
            .obligations
            .iter()
            .map(|o| {
                (
                    o.file.as_str(),
                    o.line,
                    o.enclosing_fn_name.as_deref(),
                    o.kind.as_str(),
                )
            })
            .collect();
        assert_eq!(
            names,
            [
                ("x.rs", 2, Some("inner"), "todo"),
                ("x.rs", 3, Some("outer"), "unimplemented")
            ]
        );
    }

    #[test]
    fn legacy_check_reports_lex_errors_without_clippy() {
        assert_eq!(
            rules("x.rs", "let x=r#\"truncated"),
            [(1, "syntax-error".into())]
        );
    }
}
