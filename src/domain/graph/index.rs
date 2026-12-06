//! Per-file function, type, obligation, and direct-effect indexing for `ProjectGraph`.

use super::{
    calls::{attach_tests_and_types, collect_called_names, resolve_calls},
    scopes::{file_module_path, inline_scope, is_ident, scan_file_scopes, Binding, ImportEntry},
    EffectObservations, FnNode, PolicyStatus, ProjectGraph, TypeDef,
};
use crate::domain::{
    config::PureConfig,
    diff::syntax::Syntax,
    lexer::{lex_full, Token},
    rules::{self, effects},
    seal::{self, SealManifest},
};
use std::{collections::BTreeSet, ops::Range};

pub(super) struct FileData {
    pub file: String,
    pub src: String,
    pub syntax: Syntax,
    pub imports: Vec<ImportEntry>,
    pub use_aliases: Vec<effects::UseAlias>,
    pub forbidden_io_crates: Vec<String>,
    pub local_defs: BTreeSet<(Vec<String>, String)>,
    pub bindings: Vec<Binding>,
    pub struct_fields: Vec<(String, String, String)>,
    pub fn_bodies: Vec<(usize, Range<usize>)>,
}

pub(super) fn index_project(
    sources: &[(String, String)],
    pure: &PureConfig,
    manifest: &SealManifest,
    imports: &super::CrateImports,
) -> ProjectGraph {
    let mut nodes = Vec::new();
    let mut types = Vec::new();
    let mut file_data = Vec::with_capacity(sources.len());
    let mut tests_index: Vec<(String, usize, String, BTreeSet<String>)> = Vec::new();

    for (file, src) in sources {
        let data = index_file(
            file,
            src,
            pure,
            manifest,
            &mut nodes,
            &mut types,
            &mut tests_index,
        );
        file_data.push(data);
    }

    // A bare payload name can point to an external type or to another module's
    // namesake. Require a visible project declaration before propagating through '?'.
    for fd in &file_data {
        for (id, body) in &fd.fn_bodies {
            let node = &mut nodes[*id];
            let Some(super::ReturnType::ResultOk(name)) = &node.return_type else {
                continue;
            };
            let mut definitions = types.iter().filter(|t| {
                t.name == *name
                    && super::calls::crate_root_prefix(&t.file)
                        == super::calls::crate_root_prefix(&fd.file)
            });
            let verified = definitions.next().is_some_and(|t| {
                if definitions.next().is_some() || !matches!(t.kind.as_str(), "struct" | "enum") {
                    return false;
                }
                let mut imports = fd
                    .imports
                    .iter()
                    .filter(|imp| imp.local == *name && imp.scope.contains(&body.start));
                if let Some(import) = imports.next() {
                    let mut path = t.module_path.clone();
                    path.push(t.name.clone());
                    imports.next().is_none() && import.path == path
                } else {
                    t.file == fd.file && t.module_path == node.module_path
                }
            });
            if !verified {
                node.return_type = None;
            }
        }
    }
    resolve_calls(&file_data, &mut nodes, imports);
    attach_tests_and_types(&file_data, &mut nodes, &types, &tests_index);

    ProjectGraph { nodes, types }
}

fn index_file(
    file: &str,
    src: &str,
    pure: &PureConfig,
    manifest: &SealManifest,
    nodes: &mut Vec<FnNode>,
    types: &mut Vec<TypeDef>,
    tests_index: &mut Vec<(String, usize, String, BTreeSet<String>)>,
) -> FileData {
    let module_path = file_module_path(file);
    let syntax = Syntax::new(src);
    let lexed = lex_full(src);
    let (prod_tokens, _) = rules::production_code(lexed.tokens, Vec::new());
    let (use_aliases, use_spans) = effects::collect_use_aliases(&prod_tokens);
    let pure_path = rules::is_pure_path(file, &pure.pure_dirs);

    let sealed_lines = sealed_fn_lines(file, src, manifest);
    let impl_blocks = find_impl_blocks(&syntax);
    let scopes = scan_file_scopes(&syntax, &module_path, &impl_blocks);
    collect_types(file, &module_path, &syntax, types);

    let mut shadowed: BTreeSet<&str> = scopes
        .imports
        .iter()
        .map(|imp| imp.local.as_str())
        .collect();
    for i in 0..syntax.tokens.len() {
        if syntax.excluded.get(i) == Some(&false)
            && matches!(syntax.text(i), "struct" | "enum" | "type" | "union" | "mod")
        {
            shadowed.insert(syntax.text(i + 1));
        }
    }
    let mut fn_bodies = Vec::new();
    for f in &syntax.functions {
        if f.harness_test {
            let called = collect_called_names(&syntax, f.body.clone());
            tests_index.push((file.to_owned(), f.line, f.name.clone(), called));
            continue;
        }
        if f.test || syntax.test_crate {
            continue;
        }
        let fn_scope = inline_scope(&syntax, &module_path, f.start);
        let owner = ImplBlock::enclosing(&impl_blocks, f.start);
        let impl_target = owner.map(|block| block.target.clone());
        let qualified_name = format_qualified(&fn_scope, impl_target.as_deref(), &f.name);
        let signature = extract_signature(src, &syntax, f.start, f.body.start);
        let return_type = super::scopes::declared_return_type(
            &syntax, f.start, f.body.start, owner, &shadowed,
        );
        let is_pub = signature.starts_with("pub");
        let end_line = syntax
            .tokens
            .get(f.body.end.saturating_sub(1))
            .map_or(f.line, |t| t.line);
        let open_obligations = find_obligations(&syntax, f.body.clone());
        let direct_effects = body_effects(
            &syntax,
            f.body.clone(),
            &prod_tokens,
            &use_aliases,
            &use_spans,
            &pure.forbidden_io_crates,
        );
        let id = nodes.len();
        let policy_status = if pure_path {
            PolicyStatus::PathHeuristic
        } else {
            PolicyStatus::Unconstrained
        };
        nodes.push(FnNode {
            id,
            file: file.to_owned(),
            module_path: fn_scope,
            impl_target,
            name: f.name.clone(),
            qualified_name,
            signature,
            return_type,
            line: f.line,
            end_line,
            is_pub,
            is_pure_path: pure_path,
            policy_status,
            is_sealed: is_pub && sealed_lines.contains(&(f.name.clone(), f.line)),
            open_obligations,
            callees: Vec::new(),
            callers: Vec::new(),
            covering_tests: Vec::new(),
            referenced_types: Vec::new(),
            effects: EffectObservations {
                direct: direct_effects,
                transitive: Vec::new(),
                unresolved: Vec::new(),
            },
        });
        fn_bodies.push((id, f.body.clone()));
    }

    FileData {
        file: file.to_owned(),
        src: src.to_owned(),
        syntax,
        imports: scopes.imports,
        use_aliases,
        forbidden_io_crates: pure.forbidden_io_crates.clone(),
        local_defs: scopes.defs,
        bindings: scopes.bindings,
        struct_fields: scopes.struct_fields,
        fn_bodies,
    }
}

fn sealed_fn_lines(file: &str, src: &str, manifest: &SealManifest) -> BTreeSet<(String, usize)> {
    let mut set = BTreeSet::new();
    if manifest.items.iter().any(|c| c.file == file) {
        for c in seal::extract_contracts(file, src) {
            if manifest.items.iter().any(|m| m.key() == c.key()) {
                set.insert((c.name, c.line));
            }
        }
    }
    set
}

pub(super) struct ImplBlock {
    pub target: String,
    pub generics: BTreeSet<String>,
    body: Range<usize>,
}

impl ImplBlock {
    pub(super) fn enclosing(blocks: &[Self], at: usize) -> Option<&Self> {
        blocks.iter().rev().find(|block| block.body.contains(&at))
    }
}

fn find_impl_blocks(s: &Syntax) -> Vec<ImplBlock> {
    let mut blocks = Vec::new();
    for i in 0..s.tokens.len() {
        if s.text(i) == "impl" && !s.excluded.get(i).copied().unwrap_or(false) {
            if let Some(block) = parse_impl_header(s, i) {
                blocks.push(block);
            }
        }
    }
    blocks
}

fn parse_impl_header(s: &Syntax, start: usize) -> Option<ImplBlock> {
    let mut i = start + 1;
    let mut generics = BTreeSet::new();
    if s.text(i) == "<" {
        let close = super::scopes::find_angle_close(s, i, s.tokens.len())?;
        super::scopes::collect_generic_names(s, i + 1..close, &mut generics);
        i = close + 1;
    }
    let mut angles = 0usize;
    let mut after_for = false;
    let mut candidate: Option<String> = None;
    let mut before_for: Option<String> = None;
    while i < s.tokens.len() {
        match s.text(i) {
            "{" if angles == 0 => {
                let end = s.mate(i)?;
                let target = if after_for { candidate } else { before_for }?;
                return Some(ImplBlock { target, generics, body: i..end });
            }
            ";" if angles == 0 => return None,
            "(" | "[" => i = s.mate(i)?,
            "<" => angles += 1,
            ">" if s.text(i.saturating_sub(1)) != "-" => angles = angles.saturating_sub(1),
            "for" if angles == 0 => {
                after_for = true;
                candidate = None;
            }
            "where" if angles == 0 => {
                while i < s.tokens.len() && s.text(i) != "{" {
                    if s.text(i) == ";" {
                        return None;
                    }
                    i += 1;
                }
                continue;
            }
            word if angles == 0
                && is_ident(word)
                && !matches!(word, "unsafe" | "const" | "dyn") =>
            {
                if after_for {
                    candidate = Some(word.to_owned());
                } else {
                    before_for = Some(word.to_owned());
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn format_qualified(scope: &[String], impl_target: Option<&str>, name: &str) -> String {
    let mut parts: Vec<&str> = scope.iter().map(String::as_str).collect();
    if let Some(ty) = impl_target {
        parts.push(ty);
    }
    parts.push(name);
    parts.join("::")
}

fn extract_signature(src: &str, s: &Syntax, start: usize, body_open: usize) -> String {
    let first = s.tokens.get(start).map_or(0, |t| t.start);
    let mut end_idx = body_open.saturating_sub(1);
    if s.text(end_idx) == "{" {
        end_idx = end_idx.saturating_sub(1);
    }
    let last = s.tokens.get(end_idx).map_or(first, |t| t.end);
    src.get(first..last)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn find_obligations(s: &Syntax, body: Range<usize>) -> Vec<String> {
    let mut out = Vec::new();
    for i in body {
        if s.excluded.get(i) == Some(&false)
            && matches!(s.text(i), "todo" | "unimplemented")
            && s.text(i + 1) == "!"
        {
            if let Some(tok) = s.tokens.get(i) {
                out.push(format!("{}!:{}", tok.text, tok.line));
            }
        }
    }
    out
}

fn body_effects(
    s: &Syntax,
    body: Range<usize>,
    prod_tokens: &[Token<&str>],
    use_aliases: &[effects::UseAlias],
    use_spans: &[Range<usize>],
    forbidden_crates: &[String],
) -> Vec<(usize, String)> {
    let Some(start_byte) = s.tokens.get(body.start).map(|t| t.start) else {
        return Vec::new();
    };
    let Some(end_byte) = body
        .end
        .checked_sub(1)
        .and_then(|i| s.tokens.get(i))
        .map(|t| t.end)
    else {
        return Vec::new();
    };
    let lo = prod_tokens.partition_point(|t| t.start < start_byte);
    let hi = prod_tokens.partition_point(|t| t.start < end_byte);
    if lo >= hi {
        return Vec::new();
    }
    effects::effects_in_range(prod_tokens, lo..hi, use_aliases, use_spans, forbidden_crates)
}

fn collect_types(file: &str, module_path: &[String], s: &Syntax, types: &mut Vec<TypeDef>) {
    for i in 0..s.tokens.len() {
        if s.excluded.get(i) == Some(&false)
            && matches!(s.text(i), "struct" | "enum" | "type")
            && is_ident(s.text(i + 1))
        {
            let kind = s.text(i).to_owned();
            let name = s.text(i + 1).to_owned();
            let line = s.tokens[i].line;
            let scope = inline_scope(s, module_path, i);
            let variants = if kind == "enum" {
                enum_variants(s, i + 2)
            } else {
                Vec::new()
            };
            types.push(TypeDef {
                file: file.to_owned(),
                line,
                kind,
                name,
                variants,
                module_path: scope,
            });
        }
    }
}

fn enum_variants(s: &Syntax, mut i: usize) -> Vec<String> {
    while i < s.tokens.len() && s.text(i) != "{" {
        if s.text(i) == ";" {
            return Vec::new();
        }
        i += 1;
    }
    let Some(end) = s.mate(i) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    let mut start = true;
    i += 1;
    while i < end {
        match s.text(i) {
            "#" if start => i = s.mate(i + 1).unwrap_or(i),
            "," => start = true,
            "(" | "[" | "{" => i = s.mate(i).unwrap_or(i),
            word if start && is_ident(word) => {
                names.push(word.to_owned());
                start = false;
            }
            _ => {}
        }
        i += 1;
    }
    names
}
