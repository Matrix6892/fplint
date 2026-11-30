//! P6: alias-aware detection of direct I/O, clock, print, and forbidden-crate effects.
//! Shared by both `pure-io` (single-file) and `graph` (cross-file transitive effects).

use super::{is_path_sep, matching_close, Hit};
use crate::domain::{lexer::Token, report::Principle};
use std::ops::Range;

const IO_STD_MODULES: &[&str] = &["fs", "net", "env", "process"];
const CLOCKS: &[&str] = &["SystemTime", "Instant", "Utc", "Local", "OffsetDateTime"];
const CLOCK_METHODS: &[&str] = &["now", "now_utc", "now_local", "today", "today_utc"];
const PRINT_MACROS: &[&str] = &["println", "eprintln", "print", "eprint", "dbg"];

#[derive(Debug, Clone)]
pub(crate) struct UseAlias {
    pub local: String,
    pub path: Vec<String>,
    pub scope: Range<usize>,
}

/// Collect `use` bindings (including `as` aliases and grouped imports) scoped to their enclosing block.
pub(crate) fn collect_use_aliases<S: AsRef<str>>(tokens: &[Token<S>]) -> (Vec<UseAlias>, Vec<Range<usize>>) {
    let mut aliases = Vec::new();
    let mut use_spans = Vec::new();
    let mut blocks: Vec<Range<usize>> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        while blocks.last().is_some_and(|r| r.end <= i) {
            blocks.pop();
        }
        if tokens[i].is_punct('{') {
            let end = matching_close(tokens, i);
            blocks.push(i..end);
        } else if tokens[i].is_ident("use") {
            let scope = blocks.last().cloned().unwrap_or(0..tokens.len());
            let end = parse_use_item(tokens, i + 1, &scope, &mut aliases);
            use_spans.push(i..end.saturating_add(1));
            i = end;
        }
        i += 1;
    }
    (aliases, use_spans)
}

fn parse_use_item<S: AsRef<str>>(
    tokens: &[Token<S>],
    start: usize,
    scope: &Range<usize>,
    out: &mut Vec<UseAlias>,
) -> usize {
    let mut path: Vec<String> = Vec::new();
    let mut groups: Vec<usize> = Vec::new();
    let mut alias: Option<String> = None;
    let mut i = start;
    while let Some(tok) = tokens.get(i) {
        match tok.punct() {
            Some('{') => groups.push(path.len()),
            Some(',' | '}' | ';') => {
                let prev_close = i > start && tokens[i - 1].is_punct('}');
                if !prev_close && !path.is_empty() {
                    let mut normalized = path.clone();
                    if normalized.last().is_some_and(|s| s == "self") {
                        normalized.pop();
                    }
                    if let Some(local) = alias.take().or_else(|| normalized.last().cloned()) {
                        if local != "*" && local != "_" && !normalized.is_empty() {
                            out.push(UseAlias {
                                local,
                                path: normalized,
                                scope: scope.clone(),
                            });
                        }
                    }
                }
                if tok.is_punct(';') {
                    return i;
                }
                path.truncate(groups.last().copied().unwrap_or(0));
                if tok.is_punct('}') {
                    groups.pop();
                }
            }
            Some(':') => {}
            Some('*') => path.push("*".into()),
            _ => match tok.ident() {
                Some("as") => {
                    if let Some(name) = tokens.get(i + 1).and_then(Token::ident) {
                        alias = Some(name.to_owned());
                        i += 1;
                    }
                }
                Some(word) => path.push(word.to_owned()),
                None => return i,
            },
        }
        i += 1;
    }
    tokens.len().saturating_sub(1)
}

pub(crate) fn pure_io<S: AsRef<str>>(tokens: &[Token<S>], forbidden_crates: &[String]) -> Vec<Hit> {
    let (aliases, use_spans) = collect_use_aliases(tokens);
    let mut hits = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let Some(name) = token.ident() else {
            continue;
        };
        let in_use = use_spans.iter().any(|r| r.contains(&index));
        for effect in effects_at(tokens, index, name, &aliases, forbidden_crates, in_use) {
            hits.push(Hit {
                line: token.line,
                rule: "pure-io",
                principle: Principle::P6,
                hint: format!(
                    "`{effect}` в чистом коде → получи данные аргументом, эффект исполни в вызывающем коде"
                ),
            });
        }
    }
    hits
}

/// Direct effects observed inside a specific token index range (e.g., a single function body).
pub(crate) fn effects_in_range<S: AsRef<str>>(
    tokens: &[Token<S>],
    range: Range<usize>,
    aliases: &[UseAlias],
    use_spans: &[Range<usize>],
    forbidden_crates: &[String],
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let end = range.end.min(tokens.len());
    for index in range.start..end {
        let Some(name) = tokens[index].ident() else {
            continue;
        };
        let in_use = use_spans.iter().any(|r| r.contains(&index));
        for effect in effects_at(tokens, index, name, aliases, forbidden_crates, in_use) {
            found.push((tokens[index].line, effect));
        }
    }
    found.sort();
    found.dedup();
    found
}

fn effects_at<S: AsRef<str>>(
    tokens: &[Token<S>],
    at: usize,
    name: &str,
    aliases: &[UseAlias],
    forbidden_crates: &[String],
    in_use: bool,
) -> Vec<String> {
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
    if is_forbidden_crate(name, forbidden_crates) && followed_by_path && (is_path_root || absolute) {
        return vec![name.to_string()];
    }
    if CLOCKS.contains(&name)
        && followed_by_path
        && next_ident(3).is_some_and(|m| CLOCK_METHODS.contains(&m))
    {
        return vec![format!("{name}::now")];
    }
    if PRINT_MACROS.contains(&name) && tokens.get(at + 1).is_some_and(|t| t.is_punct('!')) {
        return vec![format!("{name}!")];
    }
    if !in_use && is_path_root {
        if let Some(effect) = aliased_effect(tokens, at, name, aliases, forbidden_crates) {
            return vec![effect];
        }
    }
    Vec::new()
}

fn is_forbidden_crate(name: &str, forbidden_crates: &[String]) -> bool {
    forbidden_crates.iter().any(|c| c == name)
}

fn call_follows<S: AsRef<str>>(tokens: &[Token<S>], mut at: usize) -> bool {
    if is_path_sep(tokens, at) && tokens.get(at + 2).is_some_and(|t| t.is_punct('<')) {
        at = matching_close(tokens, at + 2) + 1;
    }
    tokens.get(at).is_some_and(|t| t.is_punct('('))
}

fn aliased_effect<S: AsRef<str>>(
    tokens: &[Token<S>],
    at: usize,
    name: &str,
    aliases: &[UseAlias],
    forbidden_crates: &[String],
) -> Option<String> {
    let alias = aliases
        .iter()
        .rev()
        .find(|a| a.local == name && a.scope.contains(&at))?;
    let followed_by_path = is_path_sep(tokens, at + 1);
    let followed_by_call = call_follows(tokens, at + 1);
    let path: Vec<&str> = alias.path.iter().map(String::as_str).collect();
    match path.as_slice() {
        [.., clock]
            if CLOCKS.contains(clock)
                && followed_by_path
                && tokens
                    .get(at + 3)
                    .and_then(Token::ident)
                    .is_some_and(|m| CLOCK_METHODS.contains(&m)) =>
        {
            Some(format!("{clock}::now"))
        }
        ["std", module] if followed_by_path => {
            member_effect(tokens, at + 3, module).then(|| format!("std::{module}"))
        }
        ["std", module, item] if followed_by_call || followed_by_path => {
            member_effect_name(module, Some(item)).then(|| format!("std::{module}"))
        }
        [first, ..]
            if is_forbidden_crate(first, forbidden_crates)
                && (followed_by_path || followed_by_call) =>
        {
            Some((*first).to_owned())
        }
        _ => None,
    }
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
    member_effect_name(module, member.and_then(Token::ident))
}

fn member_effect_name(module: &str, name: Option<&str>) -> bool {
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
