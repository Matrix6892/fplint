//! Compact diagnostics over resolved compiler evidence.
use super::lexer::{lex, Token};
use super::lints::{Diagnostic, Span};
use std::collections::BTreeMap;
pub type RustcMessage = Diagnostic;
pub const DEFAULT_TOKEN_BUDGET: usize = 160;

#[derive(Debug, Default, PartialEq)]
pub struct CompressionStats {
    pub raw_bytes: usize,
    pub compact_bytes: usize,
    pub raw_est_tokens: usize,
    pub compact_est_tokens: usize,
    pub ratio: f64,
}

impl RustcMessage {
    pub fn parse(line: &str) -> Option<Self> {
        super::lints::parse_cargo_line(line)
    }
}

fn cap(text: &str, chars: usize) -> String {
    if text.chars().nth(chars).is_none() {
        return text.into();
    }
    if chars == 0 {
        return String::new();
    }
    let mut out: String = text.chars().take(chars - 1).collect();
    out.push('…');
    out
}

fn coordinate(s: &Span) -> String {
    // Keep the file suffix and coordinates even for deeply nested build paths.
    let file = if s.file.chars().count() > 64 {
        let tail: Vec<_> = s.file.chars().rev().take(63).collect();
        format!("…{}", tail.into_iter().rev().collect::<String>())
    } else {
        s.file.clone()
    };
    format!("{file}:{}:{}", s.line_start, s.column_start)
}

fn primary(m: &RustcMessage) -> Option<&Span> {
    m.spans.iter().find(|s| s.is_primary)
}

fn description(span: &Span) -> String {
    let source = span.text.first().map(String::as_str).unwrap_or("");
    let start = span.column_start.saturating_sub(1);
    let length = if span.line_end == span.line_start && span.column_end > span.column_start {
        span.column_end - span.column_start
    } else {
        36
    };
    let excerpt: String = source.chars().skip(start).take(length.min(36)).collect();
    let snippet = excerpt.trim();
    format!(
        "{} {} {}",
        coordinate(span),
        cap(span.label.as_deref().unwrap_or(""), 64),
        cap(snippet, 36)
    )
    .trim_end()
    .into()
}

pub fn format_borrow_packet(m: &RustcMessage) -> Option<String> {
    let code = m.code.as_deref()?;
    let choice = match code {
        "E0502" | "E0503" | "E0499" | "E0506" => "Нужно прежнее значение? Извлеки его до мутации. Нужно новое? Прочитай после завершения заимствования.",
        "E0505" | "E0382" | "E0507" => "Кому нужно владение? Передай ссылку читателю или перенеси передачу владения за последнее использование.",
        "E0597" => "Кто владеет значением при последнем чтении? Продли жизнь владельца или верни данные во владении.",
        _ => return None,
    };
    let mut lines = vec![format!(
        "{code} {}",
        primary(m).map(coordinate).unwrap_or_else(|| m.file.clone())
    )];
    lines.push(cap(&m.message, 88));
    let secondary: Vec<_> = m.spans.iter().filter(|s| !s.is_primary).collect();
    let later = secondary.iter().copied().find(|s| {
        s.label
            .as_deref()
            .is_some_and(|l| l.contains("later") || l.contains("subsequent"))
    });
    let origin = secondary
        .iter()
        .copied()
        .find(|s| !later.is_some_and(|l| std::ptr::eq(l, *s)));
    if let Some(span) = origin {
        lines.push(format!("origin {}", description(span)));
    }
    if let Some(span) = later {
        lines.push(format!("use {}", description(span)));
    } else if let Some(span) = secondary.get(1) {
        lines.push(format!("related {}", description(span)));
    }
    if let Some(span) = primary(m) {
        if let Some(label) = &span.label {
            lines.push(cap(label, 54));
        }
    }
    let head = cap(
        &lines.join("\n"),
        DEFAULT_TOKEN_BUDGET * 4 - choice.chars().count() - 1,
    );
    Some(format!("{head}\n{choice}"))
}

fn root_packet(m: &RustcMessage) -> String {
    if let Some(packet) = format_borrow_packet(m) {
        return packet;
    }
    let location = primary(m).map(coordinate).unwrap_or_else(|| m.file.clone());
    let mut packet = format!(
        "{} {location} {}",
        m.code.as_deref().unwrap_or("error"),
        m.message
    );
    if let Some(span) = m
        .spans
        .iter()
        .chain(m.children.iter().flat_map(|c| &c.spans))
        .find(|s| {
            s.suggestion_applicability.as_deref() == Some("MachineApplicable")
                && s.suggested_replacement.is_some()
        })
    {
        packet.push_str(&format!(
            "\n{} → {:?}",
            coordinate(span),
            span.suggested_replacement.as_deref().unwrap_or("")
        ));
    } else if let Some(child) = m
        .children
        .iter()
        .find(|c| c.level == "help" || c.level == "note")
    {
        packet.push_str(&format!("\n{}: {}", child.level, child.message));
    }
    packet
}

fn unresolved(m: &RustcMessage) -> Option<&str> {
    match m.code.as_deref()? {
        "E0433" | "E0425" | "E0412" | "E0432" | "E0599" => m.message.split('`').nth(1),
        _ => None,
    }
}

// Adjacent method failures on the same simple receiver and outer type
// commonly originate at one fallible binding. Require consecutive source
// lines to avoid joining separate scopes that happen to reuse a name.
fn method_receiver(m: &RustcMessage) -> Option<(String, &str)> {
    if m.code.as_deref() != Some("E0599") {
        return None;
    }
    let site = primary(m)?;
    let prefix: String = site
        .text
        .first()?
        .chars()
        .take(site.column_start.checked_sub(1)?)
        .collect();
    let receiver = prefix
        .strip_suffix('.')?
        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
        .next()?;
    let ty = m.message.split('`').nth(3)?.split('<').next()?;
    if receiver.is_empty() {
        None
    } else {
        Some((receiver.into(), ty))
    }
}

/// Tie cascades to the named failure or a shared compiler-marked site. Independent
/// primary errors sharing only a file or line remain independently actionable.
fn root_groups(errors: &[RustcMessage]) -> Vec<Vec<usize>> {
    let mut parents: Vec<usize> = (0..errors.len()).collect();
    let mut symbols = BTreeMap::new();
    let mut sites = BTreeMap::new();
    for (i, m) in errors.iter().enumerate() {
        if let Some(prev) = i.checked_sub(1).and_then(|j| errors.get(j)) {
            if prev.package_id == m.package_id
                && prev.file == m.file
                && prev.line.checked_add(1) == Some(m.line)
                && method_receiver(m).is_some_and(|key| Some(key) == method_receiver(prev))
            {
                union(&mut parents, i, i - 1);
            }
        }
        if let Some(name) = unresolved(m) {
            let receiver = if matches!(m.code.as_deref(), Some("E0599" | "E0433")) {
                m.message.split('`').nth(3)
            } else {
                None
            };
            let kind = m.message.split('`').next();
            let key = (&m.package_id, &m.file, &m.code, kind, name, receiver);
            if let Some(j) = symbols.insert(key, i) {
                union(&mut parents, i, j);
            }
        }
        for s in &m.spans {
            if s.line_start == 0 || s.column_start == 0 {
                continue;
            }
            let key = (
                &m.package_id,
                &s.file,
                s.line_start,
                s.column_start,
                s.line_end,
                s.column_end,
            );
            let entry = sites.entry(key).or_insert_with(|| (Vec::new(), None));
            if let Some(owner) = entry.1 {
                union(&mut parents, i, owner);
            }
            if s.is_primary && entry.1.is_none() {
                entry.0.push(i);
            } else if !s.is_primary {
                for prior in entry.0.drain(..) {
                    union(&mut parents, i, prior);
                }
                entry.1 = Some(i);
            }
        }
    }
    link_enclosed_errors(errors, &mut parents);
    let mut groups = BTreeMap::new();
    for i in 0..errors.len() {
        groups
            .entry(root(&mut parents, i))
            .or_insert_with(Vec::new)
            .push(i);
    }
    groups
        .into_iter()
        .map(|(representative, mut members)| {
            if let Some(position) = members.iter().position(|i| *i == representative) {
                members.swap(0, position);
            }
            members
        })
        .collect()
}

/// A parser or type diagnostic can mark a whole expression that generated
/// downstream diagnostics. Require containment in the same file and a strict
/// subrange. Neighbouring expressions have independent repair sites.
fn link_enclosed_errors(errors: &[RustcMessage], parents: &mut [usize]) {
    use std::cmp::Reverse;
    let mut spans = Vec::new();
    for (i, m) in errors.iter().enumerate() {
        let Some(span) = primary(m) else { continue };
        let start = (span.line_start, span.column_start);
        let end = (span.line_end, span.column_end);
        if start.0 == 0 || start.1 == 0 || end <= start {
            continue;
        }
        let syntax = m.code.is_none()
            && ["expected", "unexpected", "unclosed", "mismatched closing"]
                .iter()
                .any(|p| m.message.starts_with(p));
        let root = syntax || m.code.as_deref() == Some("E0308");
        spans.push(((&m.package_id, &span.file), start, Reverse(end), i, root));
    }
    spans.sort_unstable();
    let mut enclosing = Vec::new();
    for (file, start, Reverse(end), i, is_root) in spans {
        enclosing.retain(|(f, _, e, _)| *f == file && *e > start);
        if let Some((_, _, _, parent)) = enclosing
            .iter()
            .rev()
            .find(|(_, s, e, _)| end <= *e && (*s != start || *e != end))
        {
            let cause = root(parents, *parent);
            let symptom = root(parents, i);
            if let Some(link) = parents.get_mut(symptom) {
                *link = cause;
            }
        }
        if is_root {
            enclosing.push((file, start, end, i));
        }
    }
}

fn root(parents: &mut [usize], mut i: usize) -> usize {
    while let Some(&p) = parents.get(i) {
        if p == i {
            break;
        }
        let grand = parents.get(p).copied().unwrap_or(p);
        if let Some(link) = parents.get_mut(i) {
            *link = grand;
        }
        i = grand;
    }
    i
}

fn union(parents: &mut [usize], i: usize, j: usize) {
    let a = root(parents, i);
    let b = root(parents, j);
    if let Some(link) = parents.get_mut(a.max(b)) {
        *link = a.min(b);
    }
}

/// Counts Unicode scalars / 4, rounded up over the entire stream. Raw stream
/// concatenates rustc rendered messages verbatim (plain message if absent).
/// Ratio is raw / compact estimated tokens. Empty output has ratio zero.
pub fn compress_errors(
    errors: &[RustcMessage],
    token_budget: impl Into<Option<usize>>,
) -> (String, CompressionStats) {
    let capacity = token_budget
        .into()
        .unwrap_or(DEFAULT_TOKEN_BUDGET)
        .saturating_mul(4);
    let mut packets = Vec::new();
    for group in root_groups(errors) {
        let Some(first) = group.first().and_then(|i| errors.get(*i)) else {
            continue;
        };
        let hidden = group.len() - 1;
        let tail = if hidden > 0 {
            format!("\n+{hidden} cascade errors hidden (pass --full to expand)")
        } else {
            String::new()
        };
        let tail = if tail.chars().count() + 12 > capacity {
            String::new()
        } else {
            tail
        };
        let head = cap(
            &root_packet(first),
            capacity.saturating_sub(tail.chars().count()),
        );
        packets.push(cap(&format!("{head}{tail}"), capacity));
    }
    let output = if capacity == 0 {
        String::new()
    } else {
        packets.join("\n")
    };
    let mut stats = CompressionStats::default();
    let mut raw_chars = 0;
    for m in errors {
        let raw = if m.rendered.is_empty() {
            &m.message
        } else {
            &m.rendered
        };
        stats.raw_bytes += raw.len();
        raw_chars += raw.chars().count();
    }
    stats.raw_est_tokens = raw_chars.div_ceil(4);
    stats.compact_bytes = output.len();
    stats.compact_est_tokens = output.chars().count().div_ceil(4);
    if stats.compact_est_tokens > 0 {
        stats.ratio = to_float(stats.raw_est_tokens) / to_float(stats.compact_est_tokens);
    }
    (output, stats)
}

fn to_float(n: usize) -> f64 {
    n.to_be_bytes()
        .iter()
        .fold(0.0, |acc, b| acc * 256.0 + f64::from(*b))
}

/// Bounded Levenshtein distance on Unicode scalars, with early row cutoff.
fn distance(a: &str, b: &str) -> Option<usize> {
    let b: Vec<_> = b.chars().collect();
    if a.chars().count().abs_diff(b.len()) > 2 {
        return None;
    }
    let mut row: Vec<_> = (0..=b.len()).collect();
    for (i, c) in a.chars().enumerate() {
        let mut previous = i;
        let mut left = i + 1;
        if let Some(first) = row.first_mut() {
            *first = left;
        }
        for (cell, d) in row.iter_mut().skip(1).zip(&b) {
            let cost = (left + 1)
                .min(*cell + 1)
                .min(previous + usize::from(c != *d));
            previous = *cell;
            *cell = cost;
            left = cost;
        }
        if row.iter().all(|n| *n > 2) {
            return None;
        }
    }
    row.last().copied().filter(|n| *n <= 2)
}

fn declaration(tokens: &[Token], start: usize) -> Option<(&Token, usize)> {
    let mut i = start + 1;
    while let Some(t) = tokens.get(i) {
        if matches!(t.ident(), Some("async" | "unsafe" | "const" | "extern"))
            || matches!(t.tok, super::lexer::Tok::Literal)
        {
            i += 1;
        } else {
            break;
        }
    }
    if !matches!(
        tokens.get(i)?.ident(),
        Some("fn" | "struct" | "enum" | "trait")
    ) {
        return None;
    }
    let name = tokens.get(i + 1)?;
    let mut depth = 0usize;
    for (j, t) in tokens.iter().enumerate().skip(i + 2) {
        match t.punct() {
            Some('{' | ';') if depth == 0 => return Some((name, j)),
            Some('(' | '[' | '<' | '{') => depth += 1,
            Some('>')
                if j.checked_sub(1)
                    .and_then(|k| tokens.get(k))
                    .is_some_and(|p| p.is_punct('-')) => {}
            Some(')' | ']' | '>' | '}') => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

/// Exact declarations precede spelling alternatives. Results share one default
/// packet budget, including separator newlines.
pub fn lookup_symbol_signatures(symbol: &str, source_files: &[(String, String)]) -> Vec<String> {
    let mut hits = Vec::new();
    for (path, src) in source_files {
        if !path.ends_with(".rs") {
            continue;
        }
        let tokens = lex(src);
        for (i, t) in tokens.iter().enumerate().filter(|(_, t)| t.is_ident("pub")) {
            let Some((name, end)) = declaration(&tokens, i) else {
                continue;
            };
            let Some(score) = name.ident().and_then(|s| distance(s, symbol)) else {
                continue;
            };
            let Some(last) = tokens.get(end) else {
                continue;
            };
            if let Some(sig) = src.get(t.start..last.start) {
                hits.push((score, format!("{}:{} {}", path, t.line, sig.trim_end())));
            }
        }
    }
    hits.sort();
    hits.dedup();
    let mut remaining = DEFAULT_TOKEN_BUDGET * 4;
    let mut results = Vec::new();
    for (_, sig) in hits {
        if remaining == 0 {
            break;
        }
        if sig.chars().count() > remaining && !results.is_empty() {
            continue;
        }
        let sig = cap(&sig, remaining);
        remaining = remaining.saturating_sub(sig.chars().count() + 1);
        results.push(sig);
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> RustcMessage {
        RustcMessage::parse(r#"{"reason":"compiler-message","message":{"level":"error","code":{"code":"E0502"},"message":"cannot borrow x","spans":[{"is_primary":true,"file_name":"x.rs","line_start":7,"column_start":3,"label":"mutable borrow"},{"file_name":"x.rs","line_start":9,"column_start":2,"label":"immutable borrow later used here"},{"file_name":"x.rs","line_start":4,"column_start":1,"label":"immutable borrow occurs here","text":[{"text":"let r = &x;"}]}],"children":[{"level":"help","message":"replace argument","spans":[{"file_name":"x.rs","line_start":7,"column_start":3,"suggested_replacement":"&x","suggestion_applicability":"MachineApplicable"}]}]}}"#).unwrap()
    }

    #[test]
    fn primary_secondary_and_child_suggestions_survive_parse() {
        let m = example();
        assert_eq!(m.spans[2].text, ["let r = &x;"]);
        assert_eq!(
            m.children[0].spans[0].suggestion_applicability.as_deref(),
            Some("MachineApplicable")
        );
        let mut generic = m;
        generic.code = Some("E0308".into());
        assert!(compress_errors(&[generic], 160)
            .0
            .contains("x.rs:7:3 → \"&x\""));
    }

    #[test]
    fn borrow_packets_use_both_sites_in_semantic_order() {
        for code in [
            "E0502", "E0503", "E0505", "E0382", "E0597", "E0499", "E0506", "E0507",
        ] {
            let mut m = example();
            m.code = Some(code.into());
            m.message = "λ".repeat(900);
            let packet = format_borrow_packet(&m).unwrap();
            assert!(packet.starts_with(&format!("{code} x.rs:7:3")));
            assert!(packet.contains("origin x.rs:4:1"));
            assert!(packet.contains("use x.rs:9:2"));
            assert!(packet.contains('?') && !packet.contains(".clone()"));
            assert!(packet.chars().count().div_ceil(4) <= 160);
        }
    }

    #[test]
    fn unresolved_names_group_across_sites_but_keep_other_causes() {
        let mut m = example();
        m.spans.truncate(1);
        m.code = Some("E0425".into());
        m.message = "cannot find function `parse_it` in this scope".into();
        let mut messages = vec![m.clone(); 12];
        for (i, item) in messages.iter_mut().enumerate() {
            item.spans[0].line_start = i + 1;
            item.rendered=format!("error[E0425]: {}\n  --> x.rs:{}:3\n   |\n{} |   parse_it();\n   |   ^^^^^^^^ not found in this scope\n\n",item.message,i+1,i+1);
        }
        m.message = "cannot find function `other` in this scope".into();
        messages.push(m);
        let (out, stats) = compress_errors(&messages, DEFAULT_TOKEN_BUDGET);
        assert!(out.contains("+11 cascade errors hidden") && out.contains("`other`"));
        let raw: String = messages
            .iter()
            .map(|m| {
                if m.rendered.is_empty() {
                    m.message.as_str()
                } else {
                    m.rendered.as_str()
                }
            })
            .collect();
        assert_eq!(stats.raw_bytes, raw.len());
        assert_eq!(stats.compact_bytes, out.len());
        assert_eq!(stats.raw_est_tokens, raw.chars().count().div_ceil(4));
        assert_eq!(stats.compact_est_tokens, out.chars().count().div_ceil(4));
        assert_eq!(
            stats.ratio,
            to_float(stats.raw_est_tokens) / to_float(stats.compact_est_tokens)
        );
    }

    #[test]
    fn equal_relative_paths_in_two_packages_keep_both_errors() {
        let first = example();
        let mut second = first.clone();
        second.package_id = Some("another".into());
        assert_eq!(root_groups(&[first, second]), [vec![0], vec![1]]);
    }

    #[test]
    fn shared_secondary_sites_link_cascades_without_merging_independent_errors() {
        let mut root = example();
        root.spans.truncate(1);
        let mut leaf = root.clone();
        leaf.code = Some("E0308".into());
        leaf.spans[0].is_primary = false;
        let mut other = root.clone();
        other.spans[0].column_start += 1;
        assert_eq!(root_groups(&[root, leaf, other]), [vec![0, 1], vec![2]]);
    }

    #[test]
    fn syntax_and_type_diagnostics_group_only_contained_sites() {
        for code in [None, Some("E0308".to_owned())] {
            let mut parent = example();
            parent.code = code;
            parent.message = "expected expression".into();
            parent.spans.truncate(1);
            parent.spans[0].line_end = 10;
            parent.spans[0].column_end = 1;
            let mut child = parent.clone();
            child.code = Some("E0282".into());
            child.spans[0].line_start = 8;
            child.spans[0].line_end = 8;
            child.spans[0].column_end = 9;
            let mut independent = child.clone();
            independent.spans[0].line_start = 11;
            independent.spans[0].line_end = 11;
            assert_eq!(
                root_groups(&[parent, child, independent]),
                [vec![0, 1], vec![2]]
            );
        }
    }

    #[test]
    fn budget_includes_footer_and_handles_zero_and_utf8() {
        let messages = [example(), example()];
        for budget in [0, 1, 8, 20, 80, 160, usize::MAX] {
            let (packet, stats) = compress_errors(&messages, budget);
            assert!(stats.compact_est_tokens <= budget);
            assert_eq!(packet.len(), stats.compact_bytes);
        }
        assert_eq!(
            compress_errors(&[], 160),
            (String::new(), CompressionStats::default())
        );
    }

    #[test]
    fn resolved_signatures_rank_exact_public_items_and_hide_implementation() {
        let files=vec![("dep/lib.rs".into(),"fn decode() {} /* pub fn decode() */ pub async fn decode<T>(x:T) -> T where T: Clone { x } pub struct Decode<T>(T); pub enum Decoder { V } pub trait DecodeX {} pub fn distant() {}".into())];
        let found = lookup_symbol_signatures("decode", &files);
        assert_eq!(found.len(), 4);
        assert!(found[0].contains("pub async fn decode<T>(x:T) -> T where T: Clone"));
        assert!(found.iter().all(|s| !s.contains('{')));
        assert!(lookup_symbol_signatures("absent", &files).is_empty());
        assert!(found.join("\n").chars().count().div_ceil(4) <= 160);
    }
}
