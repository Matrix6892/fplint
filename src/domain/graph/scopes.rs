//! Scope, import, and identifier helpers for semantic graph resolution.

use crate::domain::diff::syntax::Syntax;
use std::{collections::BTreeSet, ops::Range};

pub(super) struct ImportEntry {
    pub local: String,
    pub path: Vec<String>,
    pub scope: Range<usize>,
}

pub(super) struct FileScopes {
    pub imports: Vec<ImportEntry>,
    pub defs: BTreeSet<(Vec<String>, String)>,
    pub bindings: Vec<(String, Range<usize>)>,
}

pub(super) fn file_module_path(file: &str) -> Vec<String> {
    let stem = file.replace('\\', "/");
    let stem = stem.strip_suffix(".rs").unwrap_or(&stem);
    let path = stem
        .rsplit_once("/src/")
        .map_or(stem, |(_, s)| s)
        .trim_start_matches("src/");
    let mut parts: Vec<_> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if parts
        .last()
        .is_some_and(|s| matches!(s.as_str(), "mod" | "lib" | "main"))
    {
        parts.pop();
    }
    parts
}

pub(super) fn inline_scope(s: &Syntax, base: &[String], at: usize) -> Vec<String> {
    let mut scope = base.to_vec();
    for (name, range) in &s.modules {
        if range.contains(&at) {
            scope.push(name.clone());
        }
    }
    scope
}

pub(super) fn scan_file_scopes(s: &Syntax, base: &[String]) -> FileScopes {
    let mut imports = Vec::new();
    let mut defs = BTreeSet::new();
    let mut bindings = Vec::new();
    let mut blocks: Vec<Range<usize>> = Vec::new();
    for i in 0..s.tokens.len() {
        while blocks.last().is_some_and(|r| r.end <= i) {
            blocks.pop();
        }
        if s.excluded.get(i).copied().unwrap_or(false) {
            continue;
        }
        match s.text(i) {
            "{" => {
                if let Some(end) = s.mate(i) {
                    blocks.push(i..end);
                }
            }
            "fn" if is_ident(s.text(i + 1)) => {
                defs.insert((inline_scope(s, base, i), s.text(i + 1).to_owned()));
            }
            "let" => {
                let offset = 1 + usize::from(s.text(i + 1) == "mut");
                let name = s.text(i + offset);
                if is_ident(name) {
                    let end = blocks.last().map_or(s.tokens.len(), |r| r.end);
                    bindings.push((name.to_owned(), i + 1..end));
                }
            }
            "use" => {
                let scope = blocks.last().cloned().unwrap_or(0..s.tokens.len());
                parse_syntax_use(s, i + 1, &inline_scope(s, base, i), &scope, &mut imports);
            }
            _ => {}
        }
    }
    FileScopes {
        imports,
        defs,
        bindings,
    }
}

fn parse_syntax_use(
    s: &Syntax,
    start: usize,
    mod_scope: &[String],
    range: &Range<usize>,
    out: &mut Vec<ImportEntry>,
) {
    let mut path: Vec<String> = Vec::new();
    let mut groups: Vec<usize> = Vec::new();
    let mut alias: Option<String> = None;
    let mut i = start;
    while i < s.tokens.len() {
        match s.text(i) {
            "{" => groups.push(path.len()),
            "as" => {
                alias = Some(s.text(i + 1).to_owned());
                i += 1;
            }
            "," | "}" | ";" => {
                if s.text(i.saturating_sub(1)) != "}" && !path.is_empty() {
                    let mut norm = path.clone();
                    if norm.last().is_some_and(|x| x == "self") {
                        norm.pop();
                    }
                    if let Some(local) = alias.take().or_else(|| norm.last().cloned()) {
                        out.push(ImportEntry {
                            path: resolve_absolute(mod_scope, &norm),
                            local,
                            scope: range.clone(),
                        });
                    }
                }
                if s.text(i) == ";" {
                    break;
                }
                path.truncate(groups.last().copied().unwrap_or(0));
                if s.text(i) == "}" {
                    groups.pop();
                }
            }
            "*" => path.push("*".into()),
            ":" => {}
            word if is_ident(word) => path.push(word.to_owned()),
            _ => break,
        }
        i += 1;
    }
}

pub(super) fn resolve_absolute(scope: &[String], path: &[String]) -> Vec<String> {
    let mut out = scope.to_vec();
    let mut iter = path.iter().peekable();
    match iter.peek().map(|s| s.as_str()) {
        Some("crate") => {
            out.clear();
            iter.next();
        }
        Some("self") => {
            iter.next();
        }
        Some("super") => {
            while iter.peek().is_some_and(|s| s.as_str() == "super") {
                out.pop();
                iter.next();
            }
        }
        _ => out.clear(),
    }
    out.extend(iter.cloned());
    out
}

pub(super) fn is_ident(word: &str) -> bool {
    word.starts_with(|c: char| c.is_alphabetic() || c == '_') || word.starts_with("r#")
}
