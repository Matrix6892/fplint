//! Scope, import, binding-type, and identifier helpers for semantic graph resolution.

use super::index::ImplBlock;
use crate::domain::diff::syntax::Syntax;
use std::{collections::BTreeSet, ops::Range};

pub(super) struct ImportEntry {
    pub local: String,
    pub path: Vec<String>,
    pub scope: Range<usize>,
    pub exported: bool,
    pub mod_scope: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ReceiverType {
    /// Concrete type name confirmed by annotation or constructor expression.
    Concrete(String),
    /// Callee token of a complete initializer call. Its signature is resolved after indexing.
    CallResult(usize),
    TryResult(usize),
    /// Element of a slice/Vec whose element annotation is nominal.
    Sequence(String),
    Index,
    /// Explicit `impl Trait` / `dyn Trait` / generic param / unannotated binding.
    Unknown,
}

pub(super) struct Binding {
    pub name: String,
    pub scope: Range<usize>,
    pub ty: ReceiverType,
}

pub(super) struct FileScopes {
    pub imports: Vec<ImportEntry>,
    pub defs: BTreeSet<(Vec<String>, String)>,
    pub bindings: Vec<Binding>,
    pub struct_fields: Vec<(String, String, String)>,
}

pub(super) fn binding_at<'a>(
    bindings: &'a [Binding],
    name: &str,
    at: usize,
) -> Option<&'a Binding> {
    bindings
        .iter()
        .filter(|b| b.name == name && b.scope.contains(&at))
        .max_by_key(|b| b.scope.start)
}

pub(super) fn scalar_index(s: &Syntax, start: usize, end: usize, bindings: &[Binding]) -> bool {
    let scalar = |at| {
        s.text(at)
            .strip_suffix("usize")
            .unwrap_or(s.text(at))
            .parse::<usize>()
            .is_ok()
            || binding_at(bindings, s.text(at), at).is_some_and(|b| b.ty == ReceiverType::Index)
    };
    scalar(start)
        && (start + 1 == end
            || (start + 3 == end && matches!(s.text(start + 1), "+" | "-") && scalar(start + 2)))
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

pub(super) fn scan_file_scopes(s: &Syntax, base: &[String], impl_blocks: &[ImplBlock]) -> FileScopes {
    let child_modules: BTreeSet<_> = (0..s.tokens.len())
        .filter(|&i| s.text(i) == "mod" && is_ident(s.text(i + 1)))
        .map(|i| (inline_scope(s, base, i), s.text(i + 1).to_owned()))
        .collect();
    let mut imports = Vec::new();
    let mut defs = BTreeSet::new();
    let mut bindings = Vec::new();
    collect_fn_param_bindings(s, impl_blocks, &mut bindings);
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
                    // A let binding becomes visible only after its initializer.
                    let mut semi = i + offset + 1;
                    while semi < end && s.text(semi) != ";" {
                        semi = s.mate(semi).filter(|close| *close > semi).unwrap_or(semi) + 1;
                    }
                    let ty = infer_let_type(s, i + offset + 1, semi, &bindings);
                    bindings.push(Binding {
                        name: name.to_owned(),
                        scope: semi.saturating_add(1)..end,
                        ty,
                    });
                }
            }
            "use" => {
                let scope = blocks.last().cloned().unwrap_or(0..s.tokens.len());
                let exported = is_exported_use(s, i);
                parse_syntax_use(
                    s,
                    i + 1,
                    &inline_scope(s, base, i),
                    &scope,
                    &child_modules,
                    exported,
                    &mut imports,
                );
            }
            _ => {}
        }
    }
    collect_sequence_loops(s, &mut bindings);
    collect_slice_get_patterns(s, &mut bindings);
    collect_closure_arguments(s, &mut bindings);
    let struct_fields = collect_struct_fields(s);
    FileScopes {
        imports,
        defs,
        bindings,
        struct_fields,
    }
}

/// A unary closure argument shadows an outer variable even when its type is unknown.
fn collect_closure_arguments(s: &Syntax, bindings: &mut Vec<Binding>) {
    for open in 0..s.tokens.len() {
        if s.text(open) != "(" {
            continue;
        }
        let bar = open + 1 + usize::from(s.text(open + 1) == "move");
        if s.text(bar) != "|" || !is_ident(s.text(bar + 1)) || s.text(bar + 2) != "|" {
            continue;
        }
        let Some(close) = s.mate(open) else { continue };
        let mut end = bar + 3;
        while end < close && s.text(end) != "," {
            end = s.mate(end).filter(|next| *next > end).unwrap_or(end) + 1;
        }
        let ty = predicate_element(s, open, bindings).unwrap_or(ReceiverType::Unknown);
        bindings.push(Binding {
            name: s.text(bar + 1).to_owned(),
            scope: bar + 3..end,
            ty,
        });
    }
}

fn predicate_element(s: &Syntax, open: usize, bindings: &[Binding]) -> Option<ReceiverType> {
    let close = open.checked_sub(3)?;
    if s.text(close) != ")" || s.text(close + 1) != "." || s.text(close + 2) != "is_some_and" {
        return None;
    }
    let seq = s.mate(close)?.checked_sub(3)?;
    if s.text(seq + 1) != "."
        || seq
            .checked_sub(1)
            .is_some_and(|i| matches!(s.text(i), "." | ":"))
    {
        return None;
    }
    match s.text(seq + 2) {
        "first" | "last" if seq + 4 == close => {}
        "get" if scalar_index(s, seq + 4, close, bindings) => {}
        _ => return None,
    }
    let ReceiverType::Sequence(element) = &binding_at(bindings, s.text(seq), seq)?.ty else {
        return None;
    };
    Some(ReceiverType::Concrete(element.clone()))
}

/// In `if/while let Some(x) = slice.get(i)`, x refers to the annotated
/// element only inside the successful branch. Range indexing yields a slice.
fn collect_slice_get_patterns(s: &Syntax, bindings: &mut Vec<Binding>) {
    for i in 0..s.tokens.len() {
        if !matches!(s.text(i), "if" | "while")
            || s.text(i + 1) != "let"
            || s.text(i + 2) != "Some"
            || s.text(i + 3) != "("
            || !is_ident(s.text(i + 4))
            || s.text(i + 5) != ")"
            || s.text(i + 6) != "="
        {
            continue;
        }
        let seq = i + 7;
        let Some(Binding {
            ty: ReceiverType::Sequence(element),
            ..
        }) = binding_at(bindings, s.text(seq), seq)
        else {
            continue;
        };
        if s.text(seq + 1) != "."
            || !matches!(s.text(seq + 2), "get" | "get_mut")
            || s.text(seq + 3) != "("
        {
            continue;
        }
        let Some(close) = s.mate(seq + 3) else {
            continue;
        };
        let block = close + 1;
        if s.text(block) != "{" {
            continue;
        }
        // Restrict this inference to scalar index literals or annotated usize bindings.
        if !scalar_index(s, seq + 4, close, bindings) {
            continue;
        }
        if let Some(end) = s.mate(block) {
            bindings.push(Binding {
                name: s.text(i + 4).into(),
                scope: block + 1..end,
                ty: ReceiverType::Concrete(element.clone()),
            });
        }
    }
}

fn collect_sequence_loops(s: &Syntax, bindings: &mut Vec<Binding>) {
    for i in 0..s.tokens.len() {
        if s.text(i) != "for" || s.excluded.get(i) != Some(&false) {
            continue;
        }
        let pattern = i + 1;
        let enumerated = s.text(pattern) == "("
            && is_ident(s.text(pattern + 1))
            && s.text(pattern + 2) == ","
            && s.text(pattern + 4) == ")";
        let (name, after_pattern) = if enumerated {
            (pattern + 3, pattern + 5)
        } else {
            let name = pattern + usize::from(s.text(pattern) == "mut");
            (name, name + 1)
        };
        if !is_ident(s.text(name)) || s.text(after_pattern) != "in" {
            continue;
        }
        let mut seq = after_pattern + 1;
        if s.text(seq) == "&" {
            seq += 1 + usize::from(s.text(seq + 1) == "mut");
        }
        let Some(Binding {
            ty: ReceiverType::Sequence(element),
            ..
        }) = binding_at(bindings, s.text(seq), seq)
        else {
            continue;
        };
        let mut block = seq + 1;
        if s.text(block) == "."
            && matches!(s.text(block + 1), "iter" | "iter_mut" | "into_iter")
            && s.text(block + 2) == "("
            && s.text(block + 3) == ")"
        {
            block += 4;
        }
        if enumerated {
            if !(s.text(block) == "."
                && s.text(block + 1) == "enumerate"
                && s.text(block + 2) == "("
                && s.text(block + 3) == ")")
            {
                continue;
            }
            block += 4;
        }
        if s.text(block) == "{" {
            if let Some(end) = s.mate(block) {
                bindings.push(Binding {
                    name: s.text(name).to_owned(),
                    scope: block + 1..end,
                    ty: ReceiverType::Concrete(element.clone()),
                });
                if enumerated {
                    bindings.push(Binding {
                        name: s.text(pattern + 1).into(),
                        scope: block + 1..end,
                        ty: ReceiverType::Index,
                    });
                }
            }
        }
    }
}

fn collect_struct_fields(s: &Syntax) -> Vec<(String, String, String)> {
    let mut fields = Vec::new();
    for i in 0..s.tokens.len() {
        if s.excluded.get(i) != Some(&false) || s.text(i) != "struct" {
            continue;
        }
        let name = s.text(i + 1);
        if !is_ident(name) {
            continue;
        }
        let mut generics = BTreeSet::new();
        let mut k = i + 2;
        if s.text(k) == "<" {
            if let Some(close) = find_angle_close(s, k, s.tokens.len()) {
                collect_generic_names(s, k + 1..close, &mut generics);
                k = close + 1;
            }
        }
        while k < s.tokens.len() && !matches!(s.text(k), "{" | ";" | "(") {
            k += 1;
        }
        if s.text(k) != "{" {
            continue;
        }
        let Some(body_end) = s.mate(k) else {
            continue;
        };
        parse_struct_body_fields(s, k + 1..body_end, name, &generics, &mut fields);
    }
    fields
}

pub(super) fn collect_generic_names(s: &Syntax, range: Range<usize>, out: &mut BTreeSet<String>) {
    let mut depth = 0usize;
    let mut expect = true;
    for k in range {
        match s.text(k) {
            "<" | "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            ">" if s.text(k.saturating_sub(1)) != "-" => depth = depth.saturating_sub(1),
            "," if depth == 0 => expect = true,
            ":" if depth == 0 => expect = false,
            word if depth == 0 && expect && is_ident(word) => {
                if word.starts_with(|c: char| c.is_ascii_uppercase()) {
                    out.insert(word.to_owned());
                }
                expect = false;
            }
            _ => {}
        }
    }
}

fn parse_struct_body_fields(
    s: &Syntax,
    range: Range<usize>,
    struct_name: &str,
    generics: &BTreeSet<String>,
    out: &mut Vec<(String, String, String)>,
) {
    let mut i = range.start;
    while i < range.end {
        let mut depth = 0usize;
        let mut colon = None;
        let field_start = i;
        while i < range.end {
            match s.text(i) {
                "#" if depth == 0 && s.text(i + 1) == "[" => {
                    if let Some(end) = s.mate(i + 1) {
                        i = end + 1;
                        continue;
                    }
                }
                "(" | "[" | "{" | "<" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                ">" if s.text(i.saturating_sub(1)) != "-" => depth = depth.saturating_sub(1),
                ":" if depth == 0 && colon.is_none() && s.text(i + 1) != ":" => colon = Some(i),
                "," if depth == 0 => break,
                _ => {}
            }
            i += 1;
        }
        let field_end = i;
        if let Some(c) = colon {
            if let Some(fname_idx) = c.checked_sub(1) {
                let fname = s.text(fname_idx);
                if fname_idx >= field_start
                    && is_ident(fname)
                    && !fname.starts_with(|ch: char| ch.is_ascii_uppercase())
                {
                    if let ReceiverType::Concrete(ty) =
                        parse_type_expr(s, c + 1, field_end, generics)
                    {
                        out.push((struct_name.to_owned(), fname.to_owned(), ty));
                    }
                }
            }
        }
        i += 1;
    }
}

fn infer_let_type(s: &Syntax, start: usize, limit: usize, bindings: &[Binding]) -> ReceiverType {
    let mut i = start;
    if s.text(i) == ":" {
        let ty_start = i + 1;
        let mut ty_end = ty_start;
        let mut depth = 0usize;
        while ty_end < limit {
            match s.text(ty_end) {
                "(" | "[" | "{" | "<" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                ">" if s.text(ty_end.saturating_sub(1)) != "-" => depth = depth.saturating_sub(1),
                "=" | ";" if depth == 0 => break,
                _ => {}
            }
            ty_end += 1;
        }
        return parse_type_expr(s, ty_start, ty_end, &BTreeSet::new());
    }
    while i < limit && s.text(i) != "=" && s.text(i) != ";" {
        i += 1;
    }
    if s.text(i) != "=" {
        return ReceiverType::Unknown;
    }
    if i + 2 == limit {
        if s.text(i + 1).parse::<usize>().is_ok() {
            return ReceiverType::Index;
        }
        if let Some(binding) = binding_at(bindings, s.text(i + 1), i + 1) {
            return binding.ty.clone();
        }
    }
    if s.text(limit.saturating_sub(1)) == "?" && s.text(limit.saturating_sub(2)) == ")" {
        if let Some(callee) = s.mate(limit - 2).and_then(|open| open.checked_sub(1)) {
            // Only the entire RHS may supply the binding's type.
            let mut head = i + 1;
            while head + 2 <= callee
                && is_ident(s.text(head))
                && (s.text(head + 1) == "." || (s.text(head + 1) == ":" && s.text(head + 2) == ":"))
            {
                head += if s.text(head + 1) == "." { 2 } else { 3 };
            }
            if head == callee && is_ident(s.text(callee)) {
                return ReceiverType::TryResult(callee);
            }
        }
    }
    infer_expr_constructor_type(s, i + 1, limit)
}

fn infer_expr_constructor_type(s: &Syntax, mut i: usize, limit: usize) -> ReceiverType {
    while i < limit && matches!(s.text(i), "&" | "mut") {
        i += 1;
    }
    let mut k = i;
    while k + 2 < limit && is_ident(s.text(k)) && s.text(k + 1) == ":" && s.text(k + 2) == ":" {
        k += 3;
    }
    let ty = s.text(k);
    if !is_ident(ty) {
        return ReceiverType::Unknown;
    }
    if s.text(k + 1) == "("
        && s.mate(k + 1) == limit.checked_sub(1)
        && !ty.starts_with(|c: char| c.is_ascii_uppercase())
    {
        return ReceiverType::CallResult(k);
    }
    if matches!(
        ty,
        "Option" | "Result" | "Some" | "None" | "Ok" | "Err" | "Box" | "Arc" | "Rc" | "Vec"
    ) {
        return ReceiverType::Unknown;
    }
    if ty.starts_with(|c: char| c.is_ascii_uppercase())
        && (k + 1 == limit
            || (matches!(s.text(k + 1), "(" | "{") && s.mate(k + 1) == limit.checked_sub(1)))
    {
        return ReceiverType::Concrete(ty.to_owned());
    }
    ReceiverType::Unknown
}

/// Recover only a nominal return type written on the declaration. Skip opaque,
/// projected, generic and compound types rather than assigning the owner's type.
pub(super) fn declared_return_type(
    s: &Syntax,
    start: usize,
    body: usize,
    owner: Option<&ImplBlock>,
    shadowed: &BTreeSet<&str>,
) -> Option<super::ReturnType> {
    let (generics, open) = find_fn_generics_and_param_open(s, start, body)?;
    let decl = (start..open).find(|&i| s.text(i) == "fn")?;
    if (0..decl)
        .rev()
        .take_while(|&i| matches!(s.text(i), "async" | "unsafe" | "const"))
        .any(|i| s.text(i) == "async")
    {
        return None;
    }
    let arrow = s.mate(open)? + 1;
    if s.text(arrow) != "-" || s.text(arrow + 1) != ">" {
        return None;
    }
    let mut i = arrow + 2;
    // Recognize the prelude spelling only when the file supplies no competing Result.
    let prelude = s.text(i) == "Result"
        && !shadowed.contains("Result")
        && !shadowed.contains("*")
        && !generics.contains("Result")
        && !owner.is_some_and(|block| block.generics.contains("Result"));
    let path = if s.text(i) == ":" && s.text(i + 1) == ":" {
        i + 2
    } else {
        i
    };
    let qualified = matches!(s.text(path), "std" | "core")
        && (path != i || (!shadowed.contains(s.text(path)) && !shadowed.contains("*")))
        && s.spell(path + 1..(path + 7).min(body)) == [":", ":", "result", ":", ":", "Result"];
    let unwrap_result = prelude || qualified;
    if unwrap_result {
        let wrapper = if qualified { path + 6 } else { i };
        if s.text(wrapper + 1) != "<" {
            return None;
        }
        i = wrapper + 2;
    }
    while matches!(s.text(i), "&" | "mut") || s.text(i).starts_with('\'') {
        i += 1;
    }
    let name = s.text(i);
    let name = if name == "Self" { &owner?.target } else { name };
    let end_ok = if unwrap_result {
        s.text(i + 1) == ","
    } else {
        matches!(s.text(i + 1), "{" | "where" | "<")
    };
    if !end_ok
        || generics.contains(name)
        || owner.is_some_and(|block| block.generics.contains(name))
    {
        return None;
    }
    name.starts_with(|c: char| c.is_ascii_uppercase()).then(|| {
        if unwrap_result {
            super::ReturnType::ResultOk(name.to_owned())
        } else {
            super::ReturnType::Nominal(name.to_owned())
        }
    })
}

fn collect_fn_param_bindings(s: &Syntax, impl_blocks: &[ImplBlock], bindings: &mut Vec<Binding>) {
    for f in &s.functions {
        let Some((mut generics, open)) = find_fn_generics_and_param_open(s, f.start, f.body.start)
        else {
            continue;
        };
        let Some(close) = s.mate(open) else {
            continue;
        };
        if let Some(block) = ImplBlock::enclosing(impl_blocks, f.start) {
            generics.extend(block.generics.iter().cloned());
        }
        extract_params(s, open + 1..close, &f.body, &generics, bindings);
    }
}

fn find_fn_generics_and_param_open(
    s: &Syntax,
    start: usize,
    limit: usize,
) -> Option<(BTreeSet<String>, usize)> {
    let mut i = start;
    while i < limit && s.text(i) != "fn" {
        i += 1;
    }
    if i >= limit {
        return None;
    }
    i += 1;
    let mut generics = BTreeSet::new();
    let mut angles = 0usize;
    let mut expect_param = false;
    while i < limit {
        match s.text(i) {
            "<" => {
                angles += 1;
                if angles == 1 {
                    expect_param = true;
                }
            }
            ">" if s.text(i.saturating_sub(1)) != "-" => angles = angles.saturating_sub(1),
            "," if angles == 1 => expect_param = true,
            "(" if angles == 0 => return Some((generics, i)),
            word if angles == 1 && expect_param && is_ident(word) => {
                if word.starts_with(|c: char| c.is_ascii_uppercase()) {
                    generics.insert(word.to_owned());
                }
                expect_param = false;
            }
            ":" if angles == 1 => expect_param = false,
            _ => {}
        }
        i += 1;
    }
    None
}

fn extract_params(
    s: &Syntax,
    range: Range<usize>,
    body: &Range<usize>,
    generics: &BTreeSet<String>,
    bindings: &mut Vec<Binding>,
) {
    let mut i = range.start;
    while i < range.end {
        let param_start = i;
        let mut depth = 0usize;
        let mut colon = None;
        while i < range.end {
            match s.text(i) {
                "(" | "[" | "{" | "<" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                ">" if s.text(i.saturating_sub(1)) != "-" => depth = depth.saturating_sub(1),
                ":" if depth == 0 && colon.is_none() && s.text(i + 1) != ":" => {
                    colon = Some(i);
                }
                "," if depth == 0 => break,
                _ => {}
            }
            i += 1;
        }
        let param_end = i;
        if let Some(c) = colon {
            let ty = parse_type_expr(s, c + 1, param_end, generics);
            for k in param_start..c {
                let word = s.text(k);
                if is_ident(word)
                    && !word.starts_with(|ch: char| ch.is_ascii_uppercase())
                    && !matches!(word, "mut" | "ref" | "self" | "_")
                    && (s.text(k + 1) != ":" || s.text(k + 2) != ":")
                {
                    bindings.push(Binding {
                        name: word.to_owned(),
                        scope: body.clone(),
                        ty: ty.clone(),
                    });
                }
            }
        }
        i += 1;
    }
}

fn parse_type_expr(
    s: &Syntax,
    mut i: usize,
    end: usize,
    generics: &BTreeSet<String>,
) -> ReceiverType {
    while i < end {
        let t = s.text(i);
        if matches!(t, "&" | "mut" | "const" | "*") || t.starts_with('\'') {
            i += 1;
            continue;
        }
        break;
    }
    if i >= end {
        return ReceiverType::Unknown;
    }
    if i + 1 == end && s.text(i) == "usize" { return ReceiverType::Index; }
    if s.text(i) == "[" || (s.text(i) == "Vec" && s.text(i + 1) == "<") {
        let (begin, close) = if s.text(i) == "[" {
            (i + 1, s.mate(i))
        } else {
            (i + 2, find_angle_close(s, i + 1, end))
        };
        if let Some(close) = close {
            if let ReceiverType::Concrete(name) = parse_type_expr(s, begin, close, generics) {
                return ReceiverType::Sequence(name);
            }
        }
        return ReceiverType::Unknown;
    }
    if matches!(s.text(i), "impl" | "dyn" | "(" | "[" | "fn" | "unsafe") {
        return ReceiverType::Unknown;
    }
    let mut last_seg: Option<&str> = None;
    let mut k = i;
    while k < end {
        let w = s.text(k);
        if is_ident(w) {
            last_seg = Some(w);
            k += 1;
            if k + 1 < end && s.text(k) == ":" && s.text(k + 1) == ":" {
                k += 2;
                continue;
            }
            break;
        }
        break;
    }
    let Some(ty) = last_seg else {
        return ReceiverType::Unknown;
    };
    if matches!(ty, "Box" | "Arc" | "Rc" | "Cow") && k < end && s.text(k) == "<" {
        let inner_start = skip_leading_lifetime(s, k + 1, end);
        let inner_end = find_angle_close(s, k, end).unwrap_or(end);
        return parse_type_expr(s, inner_start, inner_end, generics);
    }
    if generics.contains(ty) || !ty.starts_with(|c: char| c.is_ascii_uppercase()) {
        return ReceiverType::Unknown;
    }
    ReceiverType::Concrete(ty.to_owned())
}

fn skip_leading_lifetime(s: &Syntax, mut i: usize, end: usize) -> usize {
    if i < end && s.text(i).starts_with('\'') {
        i += 1;
        if i < end && s.text(i) == "," {
            i += 1;
        }
    }
    i
}

pub(super) fn find_angle_close(s: &Syntax, open: usize, limit: usize) -> Option<usize> {
    let mut depth = 0usize;
    for k in open..limit {
        match s.text(k) {
            "<" => depth += 1,
            ">" if s.text(k.saturating_sub(1)) != "-" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

fn is_exported_use(s: &Syntax, use_idx: usize) -> bool {
    let Some(prev) = use_idx.checked_sub(1) else {
        return false;
    };
    if s.text(prev) == "pub" {
        return true;
    }
    s.text(prev) == ")"
        && s.mate(prev)
            .is_some_and(|open| open > 0 && s.text(open - 1) == "pub")
}

fn parse_syntax_use(
    s: &Syntax,
    start: usize,
    mod_scope: &[String],
    range: &Range<usize>,
    child_modules: &BTreeSet<(Vec<String>, String)>,
    exported: bool,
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
                        let path = if norm.first().is_some_and(|first| {
                            child_modules.contains(&(mod_scope.to_vec(), first.clone()))
                        }) {
                            let mut path = mod_scope.to_vec();
                            path.extend(norm);
                            path
                        } else {
                            resolve_absolute(mod_scope, &norm)
                        };
                        out.push(ImportEntry {
                            path,
                            local,
                            scope: range.clone(),
                            exported,
                            mod_scope: mod_scope.to_vec(),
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
