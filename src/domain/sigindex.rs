//! Public declarations from the exact source tree or rustdoc JSON supplied by Cargo.
use super::{
    json::{self, Json},
    lexer::{lex, Token},
    repair::distance,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct SymbolSig {
    name: String,
    owner: String,
    modifier: String,
    tail: String,
    path: String,
}

impl SymbolSig {
    pub fn render(&self, source_form: bool) -> String {
        let Self {
            modifier,
            name,
            tail,
            path,
            ..
        } = self;
        if source_form {
            let kind = if matches!(modifier.trim(), "struct" | "enum" | "trait") {
                ""
            } else {
                "fn "
            };
            format!("sig: {path} | pub {modifier}{kind}{name}{tail}")
        } else {
            format!("sig: {modifier}{path}::{name}{tail}")
        }
    }
}

enum Scope {
    Module(String),
    Trait(String),
    Impl(String),
    Body,
}

fn scope(tokens: &[Token]) -> Scope {
    let Some((kind, rest)) = tokens.split_first() else {
        return Scope::Body;
    };
    if kind.is_ident("impl") {
        let mut depth = 0usize;
        let mut owner = None;
        for t in rest {
            match t.punct() {
                Some('<') => depth += 1,
                Some('>') => depth = depth.saturating_sub(1),
                _ if depth == 0 && t.is_ident("where") => break,
                _ if depth == 0 && t.is_ident("for") => owner = None,
                _ if depth == 0 && t.ident().is_some() => owner = t.ident(),
                _ => {}
            }
        }
        return owner.map_or(Scope::Body, |s| Scope::Impl(s.into()));
    }
    let name = rest.first().and_then(Token::ident).unwrap_or("");
    if kind.is_ident("mod") {
        Scope::Module(name.into())
    } else if kind.is_ident("trait") {
        Scope::Trait(name.into())
    } else {
        Scope::Body
    }
}

fn symbol(prefix: &str, owner: &str, name: &str, modifier: &str, tail: &str) -> SymbolSig {
    let prefix = if owner.is_empty() {
        prefix.to_owned()
    } else {
        format!("{prefix}::{owner}")
    };
    SymbolSig {
        modifier: modifier.into(),
        name: name.into(),
        owner: owner.into(),
        tail: tail.into(),
        path: prefix,
    }
}

/// Paths are crate-root-relative. Inline and external modules use the same qualifiers.
pub fn index_crate_signatures(crate_name: &str, files: &[(String, String)]) -> Vec<SymbolSig> {
    let mut index = Vec::new();
    for (file, src) in files {
        let Some(path) = file.strip_suffix(".rs") else {
            continue;
        };
        let path = path
            .rsplit_once("/src/")
            .map(|(_, p)| p)
            .unwrap_or_else(|| path.strip_prefix("src/").unwrap_or(path));
        let module = path.strip_suffix("/mod").unwrap_or(path);
        let module = if matches!(module, "main" | "lib" | "mod") {
            ""
        } else {
            module
        };
        index.extend(index_module(crate_name, module, src).0);
    }
    index
}

fn source_declaration(
    crate_name: &str,
    module: &str,
    owner: &str,
    src: &str,
    decl: &[Token],
    name: &Token,
    keyword: &Token,
) -> Option<SymbolSig> {
    let path = if module.is_empty() {
        crate_name.into()
    } else {
        format!("{crate_name}::{}", module.replace('/', "::"))
    };
    let modifier = if keyword.is_ident("fn") {
        src.get(decl.first()?.start..keyword.start)?.trim()
    } else {
        keyword.ident()?
    };
    let modifier = if modifier.is_empty() {
        String::new()
    } else {
        format!("{modifier} ")
    };
    // Join lexer tokens, preserving punctuation adjacency and literal spelling.
    // In particular, a line comment in a multiline header cannot swallow the return type.
    let mut tail = String::new();
    let mut previous = name.end;
    for t in decl.iter().skip_while(|t| t.start < name.end) {
        if t.start != previous {
            tail.push(' ');
        }
        tail.push_str(src.get(t.start..t.end)?);
        previous = t.end;
    }
    Some(symbol(
        &path,
        owner,
        src.get(name.start..name.end)?,
        &modifier,
        &tail,
    ))
}

/// Return child module paths with declarations so the caller only reads files
/// reachable from this target, even when its entry is beside Cargo.toml.
pub fn index_module(crate_name: &str, module: &str, src: &str) -> (Vec<SymbolSig>, Vec<String>) {
    let tokens = lex(src);
    let mut index = Vec::new();
    let mut children = Vec::new();
    let mut stack = Vec::new();
    let mut i = 0;
    while let Some(t) = tokens.get(i) {
        if t.is_punct('}') {
            stack.pop();
            i += 1;
            continue;
        }
        if t.is_punct('{') {
            stack.push(Scope::Body);
            i += 1;
            continue;
        }
        if matches!(stack.last(), Some(Scope::Body)) {
            i += 1;
            continue;
        }
        let mut item = i + usize::from(t.is_ident("pub"));
        while tokens.get(item).is_some_and(|x| {
            matches!(x.ident(), Some("async" | "unsafe" | "const" | "extern"))
                || matches!(x.tok, super::lexer::Tok::Literal)
        }) {
            item += 1;
        }
        let Some(keyword) = tokens.get(item) else {
            break;
        };
        let kind = keyword.ident().unwrap_or("");
        if !matches!(kind, "mod" | "impl" | "fn" | "trait" | "struct" | "enum") {
            i += 1;
            continue;
        }
        let Some(end) = super::repair::header_end(&tokens, item + 1) else {
            break;
        };
        let mut modules = module.to_owned();
        for scope in &stack {
            if let Scope::Module(m) = scope {
                if !modules.is_empty() {
                    modules.push('/');
                }
                modules.push_str(m);
            }
        }
        let parent = match stack.last() {
            Some(Scope::Impl(s) | Scope::Trait(s)) => s.as_str(),
            _ => "",
        };
        let name = tokens.get(item + 1);
        let public = t.is_ident("pub") || matches!(stack.last(), Some(Scope::Trait(_)));
        if public && matches!(kind, "fn" | "trait" | "struct" | "enum") {
            if let Some(name) = name.filter(|name| name.ident().is_some()) {
                let start = i + usize::from(t.is_ident("pub"));
                let declaration = &tokens[start..end];
                if let Some(sig) = source_declaration(
                    crate_name,
                    &modules,
                    parent,
                    src,
                    declaration,
                    name,
                    keyword,
                ) {
                    index.push(sig);
                }
            }
        }
        if tokens[end].is_punct('{') {
            let child = if kind == "impl" || kind == "mod" || (kind == "trait" && public) {
                scope(&tokens[item..end])
            } else {
                Scope::Body
            };
            stack.push(child);
        } else if kind == "mod" {
            if let Some(name) = name.and_then(Token::ident) {
                if !modules.is_empty() {
                    modules.push('/');
                }
                modules.push_str(name);
                children.push(modules);
            }
        }
        i = end + 1;
    }
    (index, children)
}

pub fn find_closest_signatures(
    query: &str,
    receiver_hint: Option<&str>,
    index: &[SymbolSig],
    max_results: usize,
) -> Vec<SymbolSig> {
    let (qualifier, query) = query
        .rsplit_once("::")
        .map_or((None, query), |(prefix, name)| (Some(prefix), name));
    if query.is_empty() || max_results == 0 {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for sig in index {
        if qualifier.is_some_and(|q| {
            sig.path != q
                && !sig.path.strip_suffix(q).is_some_and(|s| s.ends_with("::"))
                && !sig
                    .path
                    .strip_prefix(q)
                    .is_some_and(|s| s.starts_with("::"))
        }) {
            continue;
        }
        let name = sig.name.as_str();
        let score = if query == name {
            0
        } else if name.starts_with(query) {
            1
        } else if name.contains(query) {
            2
        } else if let Some(d) = distance(query, name) {
            3 + d
        } else {
            continue;
        };
        let mismatch = receiver_hint.is_some_and(|r| r != sig.owner && r != sig.path);
        hits.push((score, mismatch, name.len().abs_diff(query.len()), sig));
    }
    hits.sort_unstable();
    hits.dedup();
    hits.into_iter()
        .take(max_results)
        .map(|(_, _, _, s)| s.clone())
        .collect()
}

fn doc_id(node: &Json) -> Option<String> {
    node.text()
        .map(str::to_owned)
        .or_else(|| node.number().map(|n| n.to_string()))
}

fn doc_type(node: &Json) -> Option<String> {
    if let Some(name) = node.get("primitive").or_else(|| node.get("generic")) {
        return Some(name.text()?.into());
    }
    if let Some(slice) = node.get("slice") {
        return Some(format!("[{}]", doc_type(slice)?));
    }
    if let Some(r) = node.get("borrowed_ref") {
        let lifetime = r
            .get("lifetime")
            .and_then(Json::text)
            .map(|l| format!("{l} "))
            .unwrap_or_default();
        let mutable = if r.get("is_mutable")?.is_true() {
            "mut "
        } else {
            ""
        };
        return Some(format!("&{lifetime}{mutable}{}", doc_type(r.get("type")?)?));
    }
    if let Some(path) = node.get("resolved_path") {
        let mut text = path
            .get("path")
            .or_else(|| path.get("name"))?
            .text()?
            .to_owned();
        if let Some(args) = path.get("args").filter(|a| **a != Json::Null) {
            let angle = args.get("angle_bracketed")?;
            if angle
                .get("constraints")
                .is_some_and(|x| !x.items().is_empty())
            {
                return None;
            }
            let args = angle
                .get("args")?
                .items()
                .iter()
                .map(|a| doc_type(a.get("type")?))
                .collect::<Option<Vec<_>>>()?;
            text.push_str(&format!("<{}>", args.join(", ")));
        }
        return Some(text);
    }
    if let Some(tuple) = node.get("tuple") {
        let args = tuple
            .items()
            .iter()
            .map(doc_type)
            .collect::<Option<Vec<_>>>()?;
        let comma = if args.len() == 1 { "," } else { "" };
        return Some(format!("({}{comma})", args.join(", ")));
    }
    None
}

fn doc_function(f: &Json) -> Option<(String, String)> {
    // Unknown generics, ABI or types need source evidence to print an exact signature.
    let generics = f.get("generics")?;
    if ["params", "where_predicates"]
        .iter()
        .any(|k| generics.get(k).is_some_and(|v| !v.items().is_empty()))
    {
        return None;
    }
    let header = f.get("header")?;
    if header.get("abi").and_then(Json::text) != Some("Rust") {
        return None;
    }
    let mut modifier = String::new();
    for (flag, word) in [
        ("is_const", "const "),
        ("is_async", "async "),
        ("is_unsafe", "unsafe "),
    ] {
        if header.get(flag).is_some_and(Json::is_true) {
            modifier.push_str(word);
        }
    }
    let sig = f.get("sig")?;
    if sig.get("is_c_variadic").is_some_and(Json::is_true) {
        return None;
    }
    let mut params = Vec::new();
    for pair in sig.get("inputs")?.items() {
        let name = pair.items().first()?.text()?;
        let ty = doc_type(pair.items().get(1)?)?;
        params.push(match (name, ty.as_str()) {
            ("self", "&Self") => "&self".into(),
            ("self", "&mut Self") => "&mut self".into(),
            ("self", "Self") => "self".into(),
            _ => format!("{name}: {ty}"),
        });
    }
    let mut tail = format!("({})", params.join(", "));
    if let Some(out) = sig.get("output").filter(|t| **t != Json::Null) {
        tail.push_str(&format!(" -> {}", doc_type(out)?));
    }
    Some((modifier, tail))
}

pub fn index_rustdoc_json(crate_name: &str, json_text: &str) -> Vec<SymbolSig> {
    json::parse(json_text)
        .ok()
        .map(|doc| doc_items(crate_name, &doc))
        .unwrap_or_default()
}

pub fn versioned_rustdoc(crate_name: &str, version: &str, json_text: &str) -> Vec<SymbolSig> {
    let Ok(doc) = json::parse(json_text) else {
        return Vec::new();
    };
    if doc.get("crate_version").and_then(Json::text) != Some(version) {
        return Vec::new();
    }
    doc_items(crate_name, &doc)
}

fn doc_items(crate_name: &str, doc: &Json) -> Vec<SymbolSig> {
    let Some(Json::Obj(items)) = doc.get("index") else {
        return Vec::new();
    };
    let paths: BTreeMap<_, _> = match doc.get("paths") {
        Some(Json::Obj(paths)) => paths.iter().map(|(id, p)| (id.as_str(), p)).collect(),
        _ => BTreeMap::new(),
    };
    let mut owners = BTreeMap::new();
    for (id, item) in items {
        let Some(inner) = item.get("inner") else {
            continue;
        };
        let relation = if let Some(imp) = inner.get("impl") {
            imp.get("for")
                .and_then(|t| t.get("resolved_path"))
                .and_then(|p| doc_id(p.get("id")?))
                .map(|owner| (owner, imp, false))
        } else {
            inner
                .get("trait")
                .filter(|_| item.get("visibility").and_then(Json::text) == Some("public"))
                .map(|t| (id.clone(), t, true))
        };
        if let Some((owner, parent, is_trait)) = relation {
            for id in parent
                .get("items")
                .map(Json::items)
                .unwrap_or_default()
                .iter()
                .filter_map(doc_id)
            {
                owners.insert(id, (owner.clone(), is_trait));
            }
        }
    }
    let mut result = Vec::new();
    for (id, item) in items {
        if item.get("crate_id").and_then(Json::number) != Some(0) {
            continue;
        }
        let owner = owners.get(id);
        if item.get("visibility").and_then(Json::text) != Some("public")
            && !owner.is_some_and(|o| o.1)
        {
            continue;
        }
        let Some(name) = item.get("name").and_then(Json::text) else {
            continue;
        };
        let Some(inner) = item.get("inner") else {
            continue;
        };
        let (modifier, tail) = if let Some(f) = inner.get("function") {
            let Some(sig) = doc_function(f) else { continue };
            sig
        } else if let Some(kind) = ["trait", "struct", "enum"]
            .into_iter()
            .find(|k| inner.get(k).is_some())
        {
            // A bare type name cannot represent generic parameters or bounds.
            let simple = inner
                .get(kind)
                .and_then(|v| v.get("generics"))
                .is_some_and(|g| {
                    ["params", "where_predicates"]
                        .iter()
                        .all(|k| g.get(k).is_some_and(|v| v.items().is_empty()))
                });
            if !simple {
                continue;
            }
            (format!("{kind} "), String::new())
        } else {
            continue;
        };
        let path_id = owner.map_or(id, |o| &o.0);
        let Some(parts) = paths.get(path_id.as_str()).and_then(|p| p.get("path")) else {
            continue;
        };
        let names: Vec<_> = parts
            .items()
            .iter()
            .skip(1)
            .filter_map(Json::text)
            .collect();
        let Some((last, parents)) = names.split_last() else {
            continue;
        };
        let mut prefix = crate_name.to_owned();
        for segment in parents {
            prefix.push_str("::");
            prefix.push_str(segment);
        }
        let owner_name = if owner.is_some() { *last } else { "" };
        result.push(symbol(&prefix, owner_name, name, &modifier, &tail));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_receivers_and_keeps_enclosing_items() {
        let src = r#"pub mod network {
            pub struct Client<T>(T); pub enum Err { Bad } pub trait Send { async fn send(&self); }
            impl<T> Client<T> where T: Clone {
                pub async fn send(&mut self, items: &[T]) -> Result<(), Err> { Ok(()) }
                fn private(&self) {}
            }
            pub fn send_many() {}
            fn inner() { pub fn hidden() {} }
        }"#;
        let idx = index_crate_signatures("api", &[("src/lib.rs".into(), src.into())]);
        let hits = find_closest_signatures("send", Some("Client"), &idx, 3);
        assert_eq!(
            hits[0].render(false),
            "sig: async api::network::Client::send(&mut self, items: &[T]) -> Result<(), Err>"
        );
        assert_eq!(
            hits[1].render(false),
            "sig: async api::network::Send::send(&self)"
        );
        assert!(hits[2].render(false).contains("send_many"));
        assert!(find_closest_signatures("hidden", None, &idx, 2).is_empty());
        assert!(find_closest_signatures("private", None, &idx, 2).is_empty());
        assert!(find_closest_signatures("send", None, &idx, 0).is_empty());
    }

    #[test]
    fn prebuilt_doc_recovers_macro_method_and_checks_version() {
        let doc = r#"{"crate_version":"3.1","paths":{"1":{"path":["library","net","Client"]}},
        "index":{"0":{"crate_id":0,"name":"send","visibility":"public","inner":{"function":{
          "sig":{"inputs":[["self",{"borrowed_ref":{"type":{"generic":"Self"},"is_mutable":true}}],
          ["items",{"borrowed_ref":{"is_mutable":false,"type":{"slice":{"primitive":"u64"}}}}]],"output":{"primitive":"usize"}},
          "generics":{"params":[],"where_predicates":[]},"header":{"abi":"Rust"}}}},
        "2":{"inner":{"impl":{"for":{"resolved_path":{"path":"Client","id":1}},"items":[0]}}}}}"#;
        let expected = "sig: renamed::net::Client::send(&mut self, items: &[u64]) -> usize";
        assert_eq!(
            index_rustdoc_json("renamed", doc)[0].render(false),
            expected
        );
        assert_eq!(
            versioned_rustdoc("renamed", "3.1", doc)[0].render(false),
            expected
        );
        assert!(versioned_rustdoc("renamed", "3.2", doc).is_empty());
        assert!(index_rustdoc_json("renamed", "invalid").is_empty());
    }
}
