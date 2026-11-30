//! A seal owns the last accepted signature for each file, scope, item kind and name.
//! Line numbers locate evidence and do not participate in identity.
use super::{
    diff::syntax::Syntax,
    json::{self, array, escape_json_str as quote, object, Json},
    lexer, rules,
};
use std::collections::{BTreeMap, BTreeSet};

mod codec;
mod obligations;
mod references;
pub use codec::ManifestError;
pub use obligations::{analyze_obligations, checklist};
pub const SCHEMA: &str = "fplint-seal-v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Fn,
    Struct,
    Enum,
    Trait,
    Type,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContractItem {
    pub file: String,
    pub scope: String,
    pub line: usize,
    pub kind: Kind,
    pub name: String,
    pub signature: String,
    pub sig_hash: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReopenRecord {
    pub item: ContractItem,
    pub new_sig: Option<String>,
    pub applied: bool,
    pub reason: String,
}
#[derive(Debug, Default)]
pub struct SealManifest {
    pub items: Vec<ContractItem>,
    pub reopened: Vec<ReopenRecord>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Drift {
    Modified { old_sig: String, new_sig: String },
    Removed { old_sig: String },
    Added,
}
#[derive(Debug)]
pub struct SealDrift {
    pub item: ContractItem,
    pub change: Drift,
    pub consumers: Vec<(String, usize)>,
}
#[derive(Debug)]
pub struct ObligationStatus {
    pub file: String,
    pub line: usize,
    pub fn_name: String,
    pub kind: String,
    pub contract_sealed: bool,
    pub has_test_ref: bool,
}

impl Kind {
    fn parse(word: &str) -> Option<Self> {
        match word {
            "fn" => Some(Self::Fn),
            "enum" => Some(Self::Enum),
            "struct" => Some(Self::Struct),
            "trait" => Some(Self::Trait),
            "type" => Some(Self::Type),
            _ => None,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Fn => "fn",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Type => "type",
        }
    }
}
pub fn sig_hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}
fn test_file(file: &str) -> bool {
    file.split(['/', '\\']).any(|p| p == "tests")
}
fn production(src: &str) -> BTreeSet<usize> {
    let (tokens, _) = rules::production_code(lexer::lex(src), Vec::new());
    tokens.into_iter().map(|t| t.start).collect()
}
fn boundary(s: &Syntax, mut i: usize) -> usize {
    let mut angles = 0usize;
    while i < s.tokens.len() {
        match s.text(i) {
            "{" | ";" if angles == 0 => break,
            "(" | "[" | "{" => i = s.mate(i).unwrap_or(i),
            "<" => angles += 1,
            ">" if s.text(i.saturating_sub(1)) != "-" => angles = angles.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    i
}
// A comma in a singleton tuple is semantic. Only discard trailing commas in
// declaration lists where the enclosing delimiter already identifies the list.
fn optional_comma(s: &Syntax, i: usize, end: usize) -> bool {
    if s.text(i) != "," {
        return false;
    }
    match s.text(i + 1) {
        "}" | ">" | "{" => true,
        ")" => s
            .mate(i + 1)
            .and_then(|open| open.checked_sub(1))
            .is_some_and(|before| {
                let word = s.text(before);
                let prefix = s.text(before.saturating_sub(1));
                (word == ">" && prefix != "-")
                    || matches!(prefix, "fn" | "struct" | "{" | ",")
                    || word == "fn"
            }),
        _ => i + 1 == end,
    }
}
fn item_at(s: &Syntax, file: &str, i: usize, scope: &[String]) -> Option<(ContractItem, usize)> {
    let mut j = i + usize::from(s.text(i) == "pub");
    if s.text(j) == "(" {
        j = s.mate(j)? + 1;
    }
    while matches!(
        s.text(j),
        "async" | "const" | "unsafe" | "extern" | "default" | "auto"
    ) || s.text(j).starts_with('"')
    {
        j += 1;
    }
    let kind = Kind::parse(s.text(j))?;
    let name = s.text(j + 1);
    let end = boundary(s, j + 2);
    let end = if s.text(end) == "{" && kind != Kind::Fn {
        s.mate(end)? + 1
    } else {
        end
    };
    let mut parts = Vec::new();
    let mut pos = i;
    while pos < end {
        if kind == Kind::Trait && s.text(pos) == "fn" && s.text(pos + 1) != "(" {
            let body = boundary(s, pos + 2);
            parts.extend(
                (pos..body)
                    .filter(|p| !optional_comma(s, *p, body))
                    .map(|p| s.text(p).to_owned()),
            );
            parts.push(";".into());
            pos = s.mate(body).unwrap_or(body) + 1;
        } else {
            if !optional_comma(s, pos, end) {
                parts.push(s.text(pos).to_owned());
            }
            pos += 1;
        }
    }
    let signature = parts.join(" ");
    Some((
        ContractItem {
            file: file.into(),
            scope: scope.join("::"),
            line: s.tokens.get(i)?.line,
            kind,
            name: name.into(),
            sig_hash: sig_hash(&signature),
            signature,
        },
        j,
    ))
}
pub fn extract_contracts(file: &str, src: &str) -> Vec<ContractItem> {
    declarations(file, src, false)
        .into_iter()
        .map(|(c, _)| c)
        .collect()
}
fn declarations(file: &str, src: &str, private: bool) -> Vec<(ContractItem, usize)> {
    if test_file(file) {
        return Vec::new();
    }
    let s = Syntax::new(src);
    let production = production(src);
    let mut out = Vec::new();
    let mut opens = BTreeMap::new();
    let mut public = BTreeSet::new();
    let mut scope = Vec::new();
    let mut closes = Vec::new();
    for (i, t) in s.tokens.iter().enumerate() {
        if closes.last() == Some(&i) {
            closes.pop();
            scope.pop();
        }
        if !production.contains(&t.start) {
            continue;
        }
        if let Some(label) = opens.remove(&i) {
            if let Some(end) = s.mate(i) {
                closes.push(end);
                scope.push(label);
            }
        }
        if matches!(s.text(i), "impl" | "mod") && s.excluded.get(i) != Some(&true) {
            let open = boundary(&s, i + 1);
            if s.text(open) == "{" {
                opens.entry(open).or_insert_with(|| {
                    if s.text(i) == "impl" {
                        format!("impl {}", s.spell(i + 1..open).join(" "))
                    } else {
                        s.text(i + 1).into()
                    }
                });
            }
        }
        if (s.text(i) == "pub" && s.excluded.get(i) != Some(&true))
            || (private && s.text(i) == "fn" && !public.contains(&i) && s.text(i + 1) != "(")
        {
            if let Some(item) = item_at(&s, file, i, &scope) {
                public.insert(item.1);
                out.push(item);
            }
        }
    }
    out
}
impl ContractItem {
    pub fn key(&self) -> (&str, &str, Kind, &str) {
        (&self.file, &self.scope, self.kind, &self.name)
    }
}
pub fn contracts(files: &[(String, String)]) -> Vec<ContractItem> {
    files
        .iter()
        .flat_map(|(f, s)| extract_contracts(f, s))
        .collect()
}

fn refers(s: &Syntax, i: usize, kind: Kind) -> bool {
    let prev = i.checked_sub(1).map_or("", |p| s.text(p));
    if matches!(
        prev,
        "fn" | "struct" | "type" | "trait" | "enum" | "mod" | "let"
    ) {
        return false;
    }
    kind != Kind::Fn || s.text(i + 1) == "(" || (s.text(i + 1) == ":" && s.text(i + 3) == "<")
}
pub fn check_seal_drift(
    manifest: &SealManifest,
    current_files: &[(String, String)],
) -> Vec<SealDrift> {
    let items = contracts(current_files);
    let mut current = BTreeMap::new();
    for item in &items {
        current
            .entry(item.key())
            .or_insert_with(Vec::new)
            .push(item);
    }
    let mut unmatched = Vec::new();
    for old in &manifest.items {
        let group = current.entry(old.key()).or_default();
        if let Some(pos) = group.iter().position(|c| c.signature == old.signature) {
            group.remove(pos);
        } else {
            unmatched.push(old);
        }
    }
    let mut drift = Vec::new();
    for old in unmatched {
        let next = current.get_mut(&old.key()).and_then(Vec::pop);
        let new_sig = next.map(|item| &item.signature);
        if manifest
            .reopened
            .iter()
            .rev()
            .find(|r| r.item.key() == old.key())
            .is_some_and(|r| {
                !r.applied && r.item.signature == old.signature && r.new_sig.as_ref() == new_sig
            })
        {
            continue;
        }
        let change = match next {
            Some(new) => Drift::Modified {
                old_sig: old.signature.clone(),
                new_sig: new.signature.clone(),
            },
            None => Drift::Removed {
                old_sig: old.signature.clone(),
            },
        };
        drift.push(SealDrift {
            item: next.unwrap_or(old).clone(),
            change,
            consumers: Vec::new(),
        });
    }
    if !drift.is_empty() {
        for (file, src) in current_files {
            let s = Syntax::new(src);
            let refs = references::References::new(file, &s);
            for d in &mut drift {
                let lines: BTreeSet<_> = s
                    .tokens
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| refs.matches(&s, *i, &d.item))
                    .map(|(_, t)| t.line)
                    .collect();
                d.consumers
                    .extend(lines.into_iter().map(|l| (file.clone(), l)));
            }
        }
    }
    drift.extend(current.into_values().flatten().map(|item| SealDrift {
        item: item.clone(),
        change: Drift::Added,
        consumers: Vec::new(),
    }));
    drift
}
impl SealDrift {
    pub fn describe(&self) -> String {
        let delta = match &self.change {
            Drift::Modified { old_sig, new_sig } => format!("{old_sig} -> {new_sig}"),
            Drift::Removed { old_sig } => format!("{old_sig} -> <removed>"),
            Drift::Added => return format!("added {}", self.item.signature),
        };
        let sites: Vec<_> = self
            .consumers
            .iter()
            .map(|(f, l)| format!("{f}:{l}"))
            .collect();
        format!(
            "reopen {}: {delta}; consumers: {}",
            self.item.name,
            sites.join(", ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracts_item_kinds_and_retains_literal_values() {
        let src = "pub(super) async unsafe fn f<'a>(x:&'a u8) {} pub struct S(pub u8); pub enum E { A = 3 } pub trait T {fn f(&self){let x=1;}} pub type A = [u8; 3]; #[cfg(test)] pub struct Hidden; mod nested { #![cfg(test)] pub fn hidden(){} }";
        let items = extract_contracts("src/lib.rs", src);
        assert_eq!(
            items.iter().map(|x| x.kind).collect::<Vec<_>>(),
            vec![Kind::Fn, Kind::Struct, Kind::Enum, Kind::Trait, Kind::Type]
        );
        let edited = extract_contracts(
            "src/lib.rs",
            &src.replace("let x=1", "let x=2").replace("3", "4"),
        );
        assert_eq!(items[3].sig_hash, edited[3].sig_hash);
        assert_ne!(items[4].sig_hash, edited[4].sig_hash);
        assert_ne!(items[2].sig_hash, edited[2].sig_hash);
        assert_eq!(sig_hash("hello"), 0xa430d84680aabd0b);
        let manifest = SealManifest {
            items,
            reopened: Vec::new(),
        };
        assert_eq!(
            SealManifest::from_json(&manifest.to_json()).unwrap().items,
            manifest.items
        );
        assert!(
            SealManifest::from_json(&manifest.to_json().replace("seal-v1", "seal-v0")).is_err()
        );
    }

    #[test]
    fn local_function_or_binding_shadows_a_namesake() {
        let src =
            "mod a {pub fn f(){}} mod b {fn f(){} fn g(){f();}} fn caller(){let f=||{}; f();}";
        let manifest = SealManifest {
            items: extract_contracts("src/lib.rs", src),
            ..Default::default()
        };
        let drift = check_seal_drift(
            &manifest,
            &[(
                "src/lib.rs".into(),
                src.replacen("pub fn f()", "pub fn f(x:u8)", 1),
            )],
        );
        assert!(drift[0].consumers.is_empty(), "{drift:?}");
    }
    #[test]
    fn distinguishes_scoped_names_and_alias_calls() {
        let old = "mod a {pub fn f() {}} mod b {pub fn f() {}}";
        let users="use crate::a::{f as target};\nfn caller(){target();\n crate::b::f();\n stringify!(crate::a::f());\n crate::a::f();}";
        let manifest = SealManifest {
            items: extract_contracts("src/lib.rs", old),
            ..Default::default()
        };
        let drift = check_seal_drift(
            &manifest,
            &[
                ("src/lib.rs".into(), old.replacen("f()", "f(x:u8)", 1)),
                ("src/client.rs".into(), users.into()),
            ],
        );
        assert_eq!(drift.len(), 1);
        assert_eq!(
            drift[0].consumers,
            vec![("src/client.rs".into(), 2), ("src/client.rs".into(), 5)]
        );
    }
}
