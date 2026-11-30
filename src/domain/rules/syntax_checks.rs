//! P1 obligations, P5 struct lifetimes, and P7 iterator-only adapter chain checks.

use super::{is_path_sep, item_end, matching_close, Hit, Obligation};
use crate::domain::{lexer::Token, report::Principle};

/// Pure iterator adapters only. Option/Result monadic combinators (`and_then`,
/// `or_else`, `map_err`, `ok_or_else`, `unwrap_or_else`, `then`) are excluded
/// because suggesting `for` for error-propagation chains is semantically wrong.
const ITERATOR_ADAPTERS: &[&str] = &[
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
];

pub(crate) fn obligations_in<S: AsRef<str>>(file: &str, tokens: &[Token<S>]) -> Vec<Obligation> {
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

pub(crate) fn struct_lifetimes<S: AsRef<str>>(tokens: &[Token<S>]) -> Vec<Hit> {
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
pub(crate) fn long_chains<S: AsRef<str>>(tokens: &[Token<S>], limit: usize) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    let mut counts: Vec<usize> = vec![0];
    let mut groups = Vec::new();
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        if let Some((name, paren)) = method_call_at(tokens, at) {
            let count = counts.last_mut();
            if let (Some(count), true) = (count, ITERATOR_ADAPTERS.contains(&name)) {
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

/// P2 anti-cheat: detect `let _ = <expr>.ok();` silently discarding a `Result` error
/// by converting it to non-`#[must_use]` `Option`.
pub(crate) fn silent_ok_discard<S: AsRef<str>>(tokens: &[Token<S>]) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut i = 0;
    while i + 3 < tokens.len() {
        if tokens[i].is_ident("let")
            && tokens[i + 1].is_ident("_")
            && tokens[i + 2].is_punct('=')
        {
            let mut end = i + 3;
            let mut depth = 0usize;
            while end < tokens.len() {
                match tokens[end].punct() {
                    Some(';' ) if depth == 0 => break,
                    Some('(' | '[' | '{') => depth += 1,
                    Some(')' | ']' | '}') => depth = depth.saturating_sub(1),
                    _ => {}
                }
                end += 1;
            }
            if end >= i + 7
                && tokens[end].is_punct(';')
                && tokens[end - 4].is_punct('.')
                && tokens[end - 3].is_ident("ok")
                && tokens[end - 2].is_punct('(')
                && tokens[end - 1].is_punct(')')
            {
                hits.push(Hit {
                    line: tokens[i].line,
                    rule: "silent-ok-discard",
                    principle: Principle::P2,
                    hint: "`.ok()` под `let _` молча скрывает ошибку `Result` → обработай ошибку или явно используй `#[expect(clippy::let_underscore_must_use, reason = \"…\")]`".into(),
                });
            }
            i = end + 1;
            continue;
        }
        i += 1;
    }
    hits
}
