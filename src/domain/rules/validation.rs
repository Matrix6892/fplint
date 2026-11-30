//! P3: invariant protection checks (`serde-bypass`, `public-validated-field`).
//! Supports cross-file `TryFrom` target aggregation and skips infallible projections.

use super::{is_path_sep, matching_close, Hit};
use crate::domain::{lexer::Token, report::Principle};
use std::collections::BTreeSet;

/// Имена типов, для которых в файле есть fallible `impl TryFrom<…> for Имя`.
pub(crate) fn try_from_targets<S: AsRef<str>>(tokens: &[Token<S>]) -> Vec<String> {
    let mut targets: Vec<String> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let has_generics = tokens.get(index + 1).is_some_and(|t| t.is_punct('<'));
        if !(token.is_ident("TryFrom") && has_generics) {
            continue;
        }
        let after = matching_close(tokens, index + 1) + 1;
        if !tokens.get(after).is_some_and(|t| t.is_ident("for")) {
            continue;
        }
        let mut cursor = after + 1;
        let mut last_ident = None;
        while let Some(t) = tokens.get(cursor) {
            if t.is_ident("where") || t.is_punct('{') || t.is_punct(';') || t.is_punct('<') {
                break;
            }
            if let Some(id) = t.ident() {
                last_ident = Some(id);
            } else if !t.is_punct(':') {
                break;
            }
            cursor += 1;
        }
        if let Some(name) = last_ident {
            if !is_infallible_impl(tokens, cursor) {
                targets.push(name.to_owned());
            }
        }
    }
    targets
}

/// Exempt `impl TryFrom<...> for T { type Error = ...::Infallible; }` projections.
fn is_infallible_impl<S: AsRef<str>>(tokens: &[Token<S>], mut cursor: usize) -> bool {
    while let Some(t) = tokens.get(cursor) {
        if t.is_punct('{') {
            let end = matching_close(tokens, cursor);
            let mut i = cursor + 1;
            while i + 3 < end {
                if tokens[i].is_ident("type")
                    && tokens[i + 1].is_ident("Error")
                    && tokens[i + 2].is_punct('=')
                {
                    let mut j = i + 3;
                    let mut last = None;
                    while j < end && !tokens[j].is_punct(';') {
                        if let Some(id) = tokens[j].ident() {
                            last = Some(id);
                        }
                        j += 1;
                    }
                    return last == Some("Infallible");
                }
                i += 1;
            }
            return false;
        }
        if t.is_punct(';') {
            return false;
        }
        if matches!(t.punct(), Some('<' | '(' | '[')) {
            cursor = matching_close(tokens, cursor);
        }
        cursor += 1;
    }
    false
}

pub(crate) fn serde_bypass<S: AsRef<str>>(
    tokens: &[Token<S>],
    extra_targets: &[String],
) -> Vec<Hit> {
    let mut checked: BTreeSet<String> = try_from_targets(tokens).into_iter().collect();
    checked.extend(extra_targets.iter().cloned());
    if checked.is_empty() {
        return Vec::new();
    }
    let mut fields = Vec::new();
    for (i, _) in tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| t.is_ident("struct"))
    {
        let Some(name) = tokens
            .get(i + 1)
            .and_then(Token::ident)
            .filter(|n| checked.contains(*n))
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
        .filter(|(name, _)| checked.contains(*name))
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
