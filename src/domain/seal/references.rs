//! Resolve explicit paths and imported aliases before matching unqualified calls.
use super::{refers, ContractItem, Syntax};

use std::collections::BTreeSet;

fn module(file: &str) -> Vec<String> {
    let stem = file.strip_suffix(".rs").unwrap_or(file);
    let path = stem
        .rsplit_once("/src/")
        .map_or(stem, |(_, s)| s)
        .trim_start_matches("src/");
    let mut parts: Vec<_> = path.split('/').map(str::to_owned).collect();
    if parts
        .last()
        .is_some_and(|s| matches!(s.as_str(), "mod" | "lib" | "main"))
    {
        parts.pop();
    }
    parts
}
fn path_word(t: &str) -> bool {
    t.starts_with(|c: char| c.is_alphabetic() || c == '_') || t.starts_with("r#")
}
fn qualifier(s: &Syntax, mut i: usize) -> Vec<String> {
    let mut path = Vec::new();
    while i >= 3 && s.text(i - 1) == ":" && s.text(i - 2) == ":" && path_word(s.text(i - 3)) {
        i -= 3;
        path.push(s.text(i).into());
    }
    path.reverse();
    path
}
fn absolute(mut scope: Vec<String>, path: &[String]) -> Vec<String> {
    let mut parts = path.iter().peekable();
    match parts.peek().map(|p| p.as_str()) {
        Some("crate") => {
            scope.clear();
            parts.next();
        }
        Some("self") => {
            parts.next();
        }
        Some("super") => {
            while parts.peek().is_some_and(|p| p.as_str() == "super") {
                scope.pop();
                parts.next();
            }
        }
        _ => scope.clear(),
    }
    scope.extend(parts.cloned());
    scope
}
struct Import {
    path: Vec<String>,
    local: String,
    range: std::ops::Range<usize>,
}
pub(super) struct References {
    module: Vec<String>,
    modules: Vec<(std::ops::Range<usize>, String)>,
    imports: Vec<Import>,
    quoted: BTreeSet<usize>,
    definitions: BTreeSet<(Vec<String>, String)>,
    bindings: Vec<(String, std::ops::Range<usize>)>,
}
impl References {
    pub(super) fn new(file: &str, s: &Syntax) -> Self {
        let mut index = Self {
            module: module(file),
            modules: Vec::new(),
            imports: Vec::new(),
            quoted: BTreeSet::new(),
            definitions: BTreeSet::new(),
            bindings: Vec::new(),
        };
        let mut blocks = Vec::new();
        for i in 0..s.tokens.len() {
            if blocks
                .last()
                .is_some_and(|r: &std::ops::Range<usize>| r.end == i)
            {
                blocks.pop();
            }
            if index.quoted.contains(&i) {
                continue;
            }
            match s.text(i) {
                "fn" | "enum" | "type" | "trait" | "struct" if path_word(s.text(i + 1)) => {
                    index
                        .definitions
                        .insert((index.scope(i), s.text(i + 1).into()));
                }
                "let" => {
                    let name = s.text(i + 1 + usize::from(s.text(i + 1) == "mut"));
                    if path_word(name) {
                        index.bindings.push((
                            name.into(),
                            i + 1..blocks.last().map_or(s.tokens.len(), |r| r.end),
                        ));
                    }
                }
                "{" => {
                    if let Some(end) = s.mate(i) {
                        blocks.push(i..end);
                    }
                }
                "mod" if s.text(i + 2) == "{" => {
                    if let Some(end) = s.mate(i + 2) {
                        index.modules.push((i + 2..end, s.text(i + 1).into()));
                    }
                }
                "use" => {
                    let scope = blocks.last().cloned().unwrap_or(0..s.tokens.len());
                    index.imports(s, i + 1, scope);
                }
                "stringify" | "macro_rules" if s.text(i + 1) == "!" => {
                    let open = i + 2 + usize::from(s.text(i) == "macro_rules");
                    if let Some(end) = s.mate(open) {
                        index.quoted.extend(i..=end);
                    }
                }
                _ => {}
            }
        }
        index
    }
    fn imports(&mut self, s: &Syntax, start: usize, scope: std::ops::Range<usize>) {
        let mut path = Vec::new();
        let mut groups = Vec::new();
        let mut alias = None;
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
                        if let Some(local) = alias.take().or_else(|| path.last().cloned()) {
                            self.imports.push(Import {
                                path: absolute(self.scope(start), &path),
                                local,
                                range: scope.clone(),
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
                word if path_word(word) => path.push(word.to_owned()),
                "*" => {
                    path.push("*".into());
                }
                ":" => {}
                _ => break,
            }
            i += 1;
        }
    }
    fn scope(&self, i: usize) -> Vec<String> {
        let mut path = self.module.clone();
        path.extend(
            self.modules
                .iter()
                .filter(|(r, _)| r.contains(&i))
                .map(|(_, m)| m.clone()),
        );
        path
    }
    pub(super) fn matches(&self, s: &Syntax, i: usize, item: &ContractItem) -> bool {
        if self.quoted.contains(&i) || !refers(s, i, item.kind) {
            return false;
        }
        let mut path = qualifier(s, i);
        path.push(s.text(i).to_owned());
        if let Some(import) = self
            .imports
            .iter()
            .rev()
            .find(|imp| imp.range.contains(&i) && path.first() == Some(&imp.local))
        {
            path.splice(..1, import.path.iter().cloned());
        } else if s.text(i) != item.name {
            return false;
        } else if path.len() == 1 {
            if i > 0 && s.text(i - 1) == "." {
                return item.scope.contains("impl ");
            }
            if self
                .bindings
                .iter()
                .any(|(name, range)| name == &item.name && range.contains(&i))
            {
                return false;
            }
            let mut expected = module(&item.file);
            expected.extend(
                item.scope
                    .split("::")
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned),
            );
            let mut scope = self.scope(i);
            loop {
                if self
                    .definitions
                    .contains(&(scope.clone(), item.name.clone()))
                {
                    return expected == scope;
                }
                if scope.pop().is_none() {
                    break;
                }
            }
            let globs: Vec<_> = self
                .imports
                .iter()
                .filter(|imp| imp.local == "*" && imp.range.contains(&i))
                .collect();
            return globs.is_empty()
                || globs
                    .iter()
                    .any(|imp| imp.path.strip_suffix(&["*".into()]) == Some(expected.as_slice()));
        } else {
            path = absolute(self.scope(i), &path);
        }
        let mut expected = module(&item.file);
        expected.extend(
            item.scope
                .split("::")
                .filter(|p| !p.is_empty())
                .map(|p| p.trim_start_matches("impl ").to_owned()),
        );
        expected.push(item.name.clone());
        path == expected
            || (path.len() == expected.len() + 1 && path.get(1..) == Some(expected.as_slice()))
    }
}
