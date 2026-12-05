//! Precision-first cross-file call resolution, unresolved-call recording,
//! covering tests, and referenced types.

use super::{
    index::FileData,
    scopes::{binding_at, is_ident, resolve_absolute, ReceiverType},
    CallEdge, FnNode, TestLink, TestRef, TypeDef, UnresolvedCall, UnresolvedTier,
};
use crate::domain::diff::syntax::Syntax;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

/// Standard value/container/combinator methods: never guessed across unrelated receivers,
/// kept in JSON as `Low` tier (since methods like `Option::map(f)` or `Vec::clone()` may
/// invoke user closures or trait impls) and folded in compact output.
const LOW_SIGNAL_STD_METHODS: &[&str] = &[
    "new", "default", "from", "into", "try_from", "try_into", "clone", "len", "is_empty",
    "push", "push_str", "pop", "get", "get_mut", "insert", "remove", "contains", "contains_key",
    "entry", "or_default", "or_insert", "or_insert_with", "iter", "iter_mut", "into_iter",
    "keys", "values", "map", "filter", "filter_map", "flat_map", "flatten", "collect", "next",
    "peek", "peekable", "unwrap", "expect", "ok", "err", "as_str", "as_ref", "as_mut",
    "as_deref", "as_deref_mut", "as_bytes", "as_slice", "as_mut_slice", "as_ptr", "as_mut_ptr",
    "as_os_str", "as_path", "to_string", "to_owned", "to_vec", "to_str", "to_string_lossy",
    "to_path_buf", "to_ascii_lowercase", "to_ascii_uppercase", "to_lowercase", "to_uppercase",
    "fmt", "eq", "ne", "cmp", "partial_cmp", "hash", "drop", "first", "first_mut", "last",
    "last_mut", "sort", "sort_by",
    "sort_by_key", "sort_unstable", "dedup", "dedup_by", "extend", "extend_from_slice", "clear",
    "drain", "retain", "split", "split_once", "rsplit_once", "split_whitespace",
    "split_terminator", "rsplit", "trim", "trim_start", "trim_end", "trim_start_matches",
    "trim_end_matches", "join", "lines", "chars", "char_indices", "bytes", "is_some",
    "is_some_and", "is_none", "is_ok", "is_ok_and", "is_err", "is_err_and", "ok_or",
    "ok_or_else", "map_err", "map_or", "map_or_else", "and_then", "or_else", "or", "and",
    "then", "then_some", "unwrap_or", "unwrap_or_else", "unwrap_or_default", "into_inner",
    "into_boxed_slice", "into_bytes", "into_string", "min", "max", "clamp", "starts_with",
    "ends_with", "strip_prefix", "strip_suffix", "replace", "replace_range", "find", "rfind",
    "position", "rposition", "any", "all", "fold", "try_fold", "reduce", "zip", "chain",
    "enumerate", "take", "take_while", "skip", "skip_while", "step_by", "rev", "cloned",
    "copied", "count", "sum", "nth", "windows", "chunks", "chunks_exact", "partition_point",
    "binary_search", "binary_search_by", "with_capacity", "reserve", "capacity", "resize",
    "swap", "swap_remove", "truncate", "splice", "copy_from_slice", "clone_from_slice", "fill",
    "repeat", "saturating_add", "saturating_sub", "saturating_mul", "checked_add",
    "checked_sub", "checked_mul", "checked_div", "wrapping_add", "wrapping_sub", "wrapping_mul",
    "div_ceil", "abs_diff", "is_ascii", "is_ascii_alphabetic", "is_ascii_alphanumeric",
    "is_ascii_digit", "is_ascii_uppercase", "is_ascii_lowercase", "is_ascii_whitespace",
    "is_alphabetic", "is_alphanumeric", "is_whitespace", "is_numeric", "parent", "file_name",
    "extension", "file_stem", "display", "ancestors", "components", "with_extension",
    "with_file_name",
    "to_le_bytes", "to_be_bytes", "from_le_bytes", "from_be_bytes", "parse", "write_str",
    "write_char", "debug_struct", "debug_tuple", "field", "finish", "source", "kind", "elapsed",
    "as_millis", "as_secs", "as_nanos", "as_micros", "duration_since", "from_utf8",
    "from_utf8_lossy", "borrow", "borrow_mut", "deref", "deref_mut", "start", "end",
    "get_or_insert", "get_or_insert_with", "split_at", "split_at_mut", "get_unchecked",
    "is_empty", "len", "build", "check", "inspect", "cycle", "fuse", "by_ref", "for_each",
    "try_for_each", "max_by", "max_by_key", "min_by", "min_by_key", "unzip", "partition",
    "intersperse", "last", "next_back", "size_hint", "is_char_boundary", "encode_utf8",
    "escape_default", "escape_debug", "from_raw_parts", "as_bytes_mut", "set_len",
    "fetch_add", "fetch_sub", "load", "store", "compare_exchange", "get_or_init",
    "clone_from", "into_keys", "into_values", "and_modify", "range", "split_last",
    "find_map", "is_none_or", "next_if", "next_if_eq", "reverse",
    "sort_unstable_by_key", "binary_search_by_key", "retain_mut", "match_indices",
    "trim_matches", "is_absolute", "is_relative", "len_utf8",
    "is_finite", "into_owned", "valid_up_to", "utf8_error", "transpose",
];

/// Trait/I/O/control methods that must never be guessed across receivers and always
/// surface as `High`-tier unresolved calls when receiver dispatch is unknown.
const HIGH_SIGNAL_METHODS: &[&str] = &[
    "flush", "write", "write_all", "write_fmt", "write_vectored", "read", "read_exact",
    "read_to_end", "read_to_string", "read_line", "read_until", "fill_buf", "consume",
    "open", "create", "create_new", "append", "remove_file", "remove_dir", "remove_dir_all",
    "rename", "copy", "hard_link", "symlink_metadata", "metadata", "exists", "try_exists",
    "is_file", "is_dir", "read_dir", "set_permissions", "mode", "set_mode", "canonicalize",
    "seek", "sync_all", "sync_data", "connect", "bind", "accept", "send", "try_send",
    "send_to", "recv", "try_recv", "recv_from", "shutdown", "spawn", "output", "status",
    "wait", "kill", "exec", "lock", "try_lock", "unlock", "env", "envs", "current_dir",
    "arg", "args", "stdin", "stdout", "stderr", "run", "call", "execute", "query", "fetch",
    "poll", "serve", "handle", "request", "post", "put", "delete", "patch", "commit",
    "rollback",
];

/// Standard value/core type and trait prefixes whose associated helpers are `Low` tier in compact view.
const LOW_SIGNAL_STD_TYPES: &[&str] = &[
    "Vec", "String", "str", "BTreeMap", "BTreeSet", "HashMap", "HashSet", "VecDeque",
    "BinaryHeap", "Option", "Result", "Box", "Rc", "Arc", "Cow", "Path", "PathBuf", "OsStr",
    "OsString", "Duration", "Range", "mem", "cmp", "iter", "slice", "char", "fmt", "ptr",
    "usize", "u8", "u16", "u32", "u64", "u128", "isize", "i8", "i16", "i32", "i64", "i128",
    "f32", "f64", "bool", "NonZeroU8", "NonZeroU16", "NonZeroU32", "NonZeroU64", "NonZeroUsize",
    "ExitCode", "ErrorKind", "Ordering", "PhantomData", "From", "Into", "TryFrom", "TryInto",
    "Default", "Clone", "AsRef", "AsMut", "Iterator", "PartialEq", "Eq", "Ord", "PartialOrd",
];

fn is_rust_keyword(word: &str) -> bool {
    matches!(
        word,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
    )
}

struct CallIndices {
    extern_crates: super::CrateImports,
    by_qualified: BTreeMap<(String, Vec<String>), Vec<usize>>,
    by_file_free: BTreeMap<(String, String), Vec<usize>>,
    by_file_impl: BTreeMap<(String, String, String), Option<usize>>,
    by_type_method: BTreeMap<(String, String), Vec<usize>>,
    methods_by_name: BTreeMap<String, Vec<usize>>,
    struct_fields: BTreeMap<(String, String), Vec<String>>,
    reexports: BTreeMap<(String, Vec<String>), Vec<String>>,
}

impl CallIndices {
    fn build(files: &[FileData], nodes: &[FnNode], imports: &super::CrateImports) -> Self {
        let mut idx = Self {
            extern_crates: imports.clone(),
            by_qualified: BTreeMap::new(),
            by_file_free: BTreeMap::new(),
            by_file_impl: BTreeMap::new(),
            by_type_method: BTreeMap::new(),
            methods_by_name: BTreeMap::new(),
            struct_fields: BTreeMap::new(),
            reexports: BTreeMap::new(),
        };
        for fd in files {
            for (st, field, ty) in &fd.struct_fields {
                let entry = idx
                    .struct_fields
                    .entry((st.clone(), field.clone()))
                    .or_default();
                if !entry.contains(ty) {
                    entry.push(ty.clone());
                }
            }
            for imp in &fd.imports {
                // Child modules may refer to their parent's private imports (including super::*).
                let at_module_scope = imp.scope.start == 0
                    || fd
                        .syntax
                        .modules
                        .iter()
                        .any(|(_, scope)| scope == &imp.scope);
                if (imp.exported || at_module_scope) && imp.local != "*" && imp.local != "_" {
                    let mut exported_key = imp.mod_scope.clone();
                    exported_key.push(imp.local.clone());
                    idx.reexports.insert(
                        (crate_root_prefix(&fd.file).to_owned(), exported_key),
                        imp.path.clone(),
                    );
                }
            }
        }
        for n in nodes {
            let mut key = n.module_path.clone();
            if let Some(ty) = &n.impl_target {
                key.push(ty.clone());
                idx.by_file_impl
                    .entry((n.file.clone(), ty.clone(), n.name.clone()))
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(n.id));
                if has_self_receiver(&n.signature) {
                    idx.by_type_method
                        .entry((ty.clone(), n.name.clone()))
                        .or_default()
                        .push(n.id);
                    idx.methods_by_name
                        .entry(n.name.clone())
                        .or_default()
                        .push(n.id);
                }
            } else {
                idx.by_file_free
                    .entry((n.file.clone(), n.name.clone()))
                    .or_default()
                    .push(n.id);
            }
            key.push(n.name.clone());
            idx.by_qualified
                .entry((crate_root_prefix(&n.file).to_owned(), key))
                .or_default()
                .push(n.id);
        }
        idx
    }

    fn lookup_qualified(&self, file: &str, path: &[String]) -> Option<usize> {
        let mut key = (crate_root_prefix(file).to_owned(), path.to_vec());
        let mut seen = BTreeSet::new();
        loop {
            if let Some(ids) = self.by_qualified.get(&key) {
                return match ids.as_slice() {
                    [id] => Some(*id),
                    _ => None,
                };
            }
            // A re-export may alias a type or module prefix (Alias::method).
            let alias = (1..=key.1.len()).rev().find_map(|end| {
                let prefix = key.1[..end].to_vec();
                self.reexports
                    .get(&(key.0.clone(), prefix.clone()))
                    .map(|target| (prefix, target))
            });
            if let Some((prefix, target)) = alias {
                if !seen.insert((key.0.clone(), prefix.clone())) {
                    return None;
                }
                key.1.splice(..prefix.len(), target.iter().cloned());
            } else if key.0 == crate_root_prefix(file) && key.1.len() > 1 {
                let root = self
                    .extern_crates
                    .get(&(file.to_owned(), key.1[0].clone()))?;
                key.0 = root.clone();
                key.1.remove(0);
            } else {
                return None;
            }
        }
    }
}

pub(super) fn resolve_calls(files: &[FileData], nodes: &mut [FnNode], imports: &super::CrateImports) {
    let idx = CallIndices::build(files, nodes, imports);
    let mut edges: Vec<(usize, usize, usize)> = Vec::new();
    let mut unresolved_by_node: Vec<(usize, Vec<UnresolvedCall>)> = Vec::new();
    for fd in files {
        for (caller_id, body) in &fd.fn_bodies {
            let caller_impl = nodes[*caller_id].impl_target.clone();
            let caller_scope = nodes[*caller_id].module_path.clone();
            let (hits, unresolved) = scan_body_calls(
                fd,
                body.clone(),
                &caller_scope,
                caller_impl.as_deref(),
                &nodes[*caller_id].effects.direct,
                nodes,
                &idx,
            );
            for (target, line) in hits {
                if target != *caller_id {
                    edges.push((*caller_id, target, line));
                }
            }
            if !unresolved.is_empty() {
                unresolved_by_node.push((*caller_id, unresolved));
            }
        }
    }
    for (caller, target, line) in edges {
        nodes[caller].callees.push(CallEdge { target, line });
        nodes[target].callers.push(CallEdge {
            target: caller,
            line,
        });
    }
    for (id, mut calls) in unresolved_by_node {
        calls.sort();
        calls.dedup();
        nodes[id].effects.unresolved = calls;
    }
    for n in nodes.iter_mut() {
        n.callees.sort();
        n.callees.dedup_by(|a, b| a.target == b.target);
        n.callers.sort();
        n.callers.dedup_by(|a, b| a.target == b.target);
    }
}

fn scan_body_calls(
    fd: &FileData,
    body: Range<usize>,
    caller_scope: &[String],
    caller_impl: Option<&str>,
    direct_effects: &[(usize, String)],
    nodes: &[FnNode],
    idx: &CallIndices,
) -> (Vec<(usize, usize)>, Vec<UnresolvedCall>) {
    let s = &fd.syntax;
    let mut hits = Vec::new();
    let mut unresolved = Vec::new();
    for i in body {
        if s.excluded.get(i) != Some(&false) {
            continue;
        }
        let name = s.text(i);
        if !is_ident(name) || is_rust_keyword(name) || !call_follows_syntax(s, i + 1) {
            continue;
        }
        if i > 0 && matches!(s.text(i - 1), "fn" | "struct" | "enum" | "trait") {
            continue;
        }
        let line = s.tokens[i].line;
        if i > 0 && s.text(i - 1) == "." {
            if let Some(target) = resolve_dot_call(fd, i, name, caller_impl, nodes, idx) {
                hits.push((target, line));
            } else {
                unresolved.push(classify_unresolved_method(fd, i, name, line, nodes, idx));
            }
            continue;
        }
        let qual = qualifier_before(s, i);
        if qual.as_slice() == ["Self"] {
            if let Some(target) = caller_impl.and_then(|ty| {
                idx.by_file_impl
                    .get(&(fd.file.clone(), ty.to_owned(), name.to_owned()))
                    .copied().flatten()
            }) {
                hits.push((target, line));
            } else if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
                unresolved.push(classify_unresolved_path(
                    fd, i, &qual, name, line, false, nodes,
                ));
            }
            continue;
        }
        if let Some(target) = resolve_path_call(fd, i, caller_scope, &qual, name, idx) {
            hits.push((target, line));
            continue;
        }
        if name.starts_with(|c: char| c.is_ascii_uppercase()) {
            continue;
        }
        if is_direct_effect_call(fd, &qual, name, line, direct_effects) {
            continue;
        }
        let is_local_binding = qual.is_empty()
            && fd
                .bindings
                .iter()
                .any(|b| b.name == name && b.scope.contains(&i));
        unresolved.push(classify_unresolved_path(
            fd,
            i,
            &qual,
            name,
            line,
            is_local_binding,
            nodes,
        ));
    }
    (hits, unresolved)
}

fn resolve_dot_call(
    fd: &FileData,
    i: usize,
    name: &str,
    caller_impl: Option<&str>,
    nodes: &[FnNode],
    idx: &CallIndices,
) -> Option<usize> {
    let s = &fd.syntax;
    if i >= 2 && s.text(i - 2) == "self" {
        let ty = caller_impl?;
        return idx
            .by_file_impl
            .get(&(fd.file.clone(), ty.to_owned(), name.to_owned()))
            .copied().flatten();
    }
    let (receiver_ty, origin) = confirmed_receiver_type(fd, i, caller_impl, nodes, idx)?;
    let ids = idx.by_type_method.get(&(receiver_ty, name.to_owned()))?;
    let mut reachable = ids.iter().copied().filter(|&id| {
        nodes.get(id).is_some_and(|n| can_reach_method(fd, origin, n, idx))
    });
    let target = reachable.next()?;
    reachable.next().is_none().then_some(target)
}

fn confirmed_receiver_type<'a>(
    fd: &'a FileData,
    method_idx: usize,
    caller_impl: Option<&str>,
    nodes: &'a [FnNode],
    idx: &CallIndices,
) -> Option<(String, &'a str)> {
    let s = &fd.syntax;
    let recv_idx = method_idx.checked_sub(2)?;
    let recv = s.text(recv_idx);
    // Ident or field chain (`x.method()`, `self.buf.method()`, `node.effects.method()`).
    if is_ident(recv) && !is_rust_keyword(recv) {
        let mut chain = vec![(recv_idx, recv)];
        let mut cur = recv_idx;
        while cur >= 2 && s.text(cur - 1) == "." {
            let prev_idx = cur - 2;
            let prev = s.text(prev_idx);
            if prev == "self" || (is_ident(prev) && !is_rust_keyword(prev)) {
                chain.push((prev_idx, prev));
                cur = prev_idx;
                if prev == "self" {
                    break;
                }
            } else {
                return None;
            }
        }
        if cur > 0 && (s.text(cur - 1) == "." || (cur >= 2 && s.text(cur - 1) == ":" && s.text(cur - 2) == ":")) {
            return None;
        }
        chain.reverse();
        let (base_idx, base) = chain[0];
        let (mut current_ty, origin) = if base == "self" {
            (caller_impl?.to_owned(), fd.file.as_str())
        } else {
            let binding = binding_at(&fd.bindings, base, base_idx)?;
            match &binding.ty {
                ReceiverType::Concrete(ty) => (ty.clone(), fd.file.as_str()),
                ReceiverType::CallResult(callee) => {
                    call_result_type(fd, *callee, caller_impl, nodes, idx)?
                }
                ReceiverType::Sequence(_) | ReceiverType::Index | ReceiverType::Unknown => return None,
            }
        };
        for &(_, field) in &chain[1..] {
            let tys = idx.struct_fields.get(&(current_ty, field.to_owned()))?;
            if tys.len() != 1 {
                return None;
            }
            current_ty = tys[0].clone();
        }
        return Some((current_ty, origin));
    }
    // A call's result type comes from its declaration, including for associated functions.
    if recv == "]" {
        let open = s.mate(recv_idx)?;
        if !super::scopes::scalar_index(s, open + 1, recv_idx, &fd.bindings) { return None; }
        let base = open.checked_sub(1)?;
        if base > 0 && matches!(s.text(base - 1), "." | ":") { return None; }
        let binding = binding_at(&fd.bindings, s.text(base), base)?;
        if let ReceiverType::Sequence(element) = &binding.ty {
            return Some((element.clone(), &fd.file));
        }
    } else if recv == ")" {
        let open = s.mate(recv_idx)?;
        let fn_idx = open.checked_sub(1)?;
        return call_result_type(fd, fn_idx, caller_impl, nodes, idx);
    } else if recv == "}" {
        let open = s.mate(recv_idx)?;
        let ty_idx = open.checked_sub(1)?;
        let ty = s.text(ty_idx);
        if ty.starts_with(|c: char| c.is_ascii_uppercase()) {
            return Some((ty.to_owned(), &fd.file));
        }
    }
    None
}

fn call_result_type<'a>(
    fd: &FileData,
    at: usize,
    owner: Option<&str>,
    nodes: &'a [FnNode],
    idx: &CallIndices,
) -> Option<(String, &'a str)> {
    let s = &fd.syntax;
    if !is_ident(s.text(at)) || at.checked_sub(1).is_some_and(|i| s.text(i) == ".") {
        return None;
    }
    let qual = qualifier_before(s, at);
    let target = if qual.as_slice() == ["Self"] {
        idx.by_file_impl
            .get(&(fd.file.clone(), owner?.to_owned(), s.text(at).to_owned()))
            .copied()
            .flatten()?
    } else {
        let scope = super::scopes::inline_scope(s, &fd.module_path, at);
        resolve_path_call(fd, at, &scope, &qual, s.text(at), idx)?
    };
    let declaration = nodes.get(target)?;
    Some((declaration.return_type.clone()?, &declaration.file))
}

fn classify_unresolved_method(
    fd: &FileData,
    i: usize,
    name: &str,
    line: usize,
    nodes: &[FnNode],
    idx: &CallIndices,
) -> UnresolvedCall {
    let expr = extract_method_call_expr(fd, i, name);
    if HIGH_SIGNAL_METHODS.contains(&name) {
        return UnresolvedCall {
            line,
            expr,
            reason: "unresolved trait/effectful method dispatch".into(),
            tier: UnresolvedTier::High,
        };
    }
    if LOW_SIGNAL_STD_METHODS.contains(&name) {
        return UnresolvedCall {
            line,
            expr,
            reason: "low-signal method name; receiver dispatch unresolved".into(),
            tier: UnresolvedTier::Low,
        };
    }
    if let Some(ids) = idx.methods_by_name.get(name) {
        if ids.len() > 1 {
            let has_effectful = ids
                .iter()
                .filter_map(|&id| nodes.get(id))
                .any(|n| !n.effects.direct.is_empty());
            return UnresolvedCall {
                line,
                expr,
                reason: format!("ambiguous method dispatch ({} candidates)", ids.len()),
                tier: if has_effectful {
                    UnresolvedTier::High
                } else {
                    UnresolvedTier::Low
                },
            };
        }
    }
    UnresolvedCall {
        line,
        expr,
        reason: "unresolved trait or external method dispatch".into(),
        tier: UnresolvedTier::High,
    }
}

fn classify_unresolved_path(
    fd: &FileData,
    i: usize,
    qual: &[String],
    name: &str,
    line: usize,
    is_local_binding: bool,
    _nodes: &[FnNode],
) -> UnresolvedCall {
    let qmark = call_has_trailing_qmark(&fd.syntax, i + 1);
    let suffix = if qmark { "()?" } else { "()" };
    let expr = if qual.is_empty() {
        format!("{name}{suffix}")
    } else {
        format!("{}::{name}{suffix}", qual.join("::"))
    };
    if is_local_binding {
        return UnresolvedCall {
            line,
            expr,
            reason: format!("indirect call via parameter/binding `{name}`"),
            tier: UnresolvedTier::High,
        };
    }
    let is_std_type_helper = qual.first().is_some_and(|head| {
        matches!(head.as_str(), "std" | "core" | "alloc")
            || LOW_SIGNAL_STD_TYPES.contains(&head.as_str())
    }) || qual
        .last()
        .is_some_and(|tail| LOW_SIGNAL_STD_TYPES.contains(&tail.as_str()))
        || (!qual.is_empty() && name == "default");
    if is_std_type_helper && !HIGH_SIGNAL_METHODS.contains(&name) {
        return UnresolvedCall {
            line,
            expr,
            reason: "std/core associated call".into(),
            tier: UnresolvedTier::Low,
        };
    }
    UnresolvedCall {
        line,
        expr,
        reason: "unresolved external or indirect call".into(),
        tier: UnresolvedTier::High,
    }
}

fn extract_method_call_expr(fd: &FileData, i: usize, name: &str) -> String {
    let s = &fd.syntax;
    let mut start = i;
    let mut k = i;
    while k > 0 {
        let prev = k - 1;
        match s.text(prev) {
            "." | "?" | ":" => {
                start = prev;
                k = prev;
            }
            ")" | "]" => {
                if let Some(open) = s.mate(prev) {
                    start = open;
                    k = open;
                } else {
                    break;
                }
            }
            ">" if prev > 0 && s.text(prev - 1) != "-" => {
                if let Some(open) = find_matching_angle_open(s, prev) {
                    if open >= 2 && s.text(open - 1) == ":" && s.text(open - 2) == ":" {
                        start = open - 2;
                        k = open - 2;
                        continue;
                    }
                }
                break;
            }
            word if is_ident(word) && !is_expr_boundary_keyword(word) => {
                start = prev;
                k = prev;
                if prev == 0 || !matches!(s.text(prev - 1), "." | ":") {
                    break;
                }
            }
            _ => break,
        }
    }
    let end_tok = call_end_token(s, i + 1);
    let qmark = s.text(end_tok + 1) == "?";
    let final_tok = if qmark { end_tok + 1 } else { end_tok };
    if let (Some(first), Some(last)) = (s.tokens.get(start), s.tokens.get(final_tok)) {
        if let Some(raw) = fd.src.get(first.start..last.end) {
            let compact = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            if compact.len() <= 64 {
                return compact;
            }
        }
    }
    let suffix = if qmark { "()?" } else { "()" };
    format!(".{name}{suffix}")
}

fn find_matching_angle_open(s: &Syntax, close: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut k = close;
    while k > 0 {
        k -= 1;
        match s.text(k) {
            ">" if k == 0 || s.text(k - 1) != "-" => depth += 1,
            "<" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(k);
                }
            }
            ")" | "]" | "}" => k = s.mate(k)?,
            ";" | "{" => return None,
            _ => {}
        }
    }
    None
}

fn is_expr_boundary_keyword(word: &str) -> bool {
    matches!(
        word,
        "let"
            | "return"
            | "if"
            | "else"
            | "match"
            | "while"
            | "for"
            | "in"
            | "loop"
            | "break"
            | "continue"
            | "as"
            | "move"
            | "mut"
            | "ref"
            | "pub"
            | "fn"
    )
}

fn call_end_token(s: &Syntax, mut i: usize) -> usize {
    if s.text(i) == ":" && s.text(i + 1) == ":" && s.text(i + 2) == "<" {
        let mut depth = 1usize;
        i += 3;
        while i < s.tokens.len() && depth > 0 {
            match s.text(i) {
                "<" => depth += 1,
                ">" if s.text(i.saturating_sub(1)) != "-" => depth -= 1,
                "(" | "[" | "{" => i = s.mate(i).unwrap_or(i),
                _ => {}
            }
            i += 1;
        }
    }
    if s.text(i) == "(" {
        s.mate(i).unwrap_or(i)
    } else {
        i.saturating_sub(1)
    }
}

fn call_has_trailing_qmark(s: &Syntax, after_ident: usize) -> bool {
    let end = call_end_token(s, after_ident);
    s.text(end + 1) == "?"
}

fn is_direct_effect_call(
    fd: &FileData,
    qual: &[String],
    name: &str,
    line: usize,
    direct_effects: &[(usize, String)],
) -> bool {
    if !direct_effects.iter().any(|(l, _)| *l == line) {
        return false;
    }
    let mut path: Vec<String> = qual.to_vec();
    path.push(name.to_owned());
    if let Some(first) = path.first().cloned() {
        if let Some(alias) = fd.use_aliases.iter().rev().find(|a| a.local == first) {
            path.splice(..1, alias.path.iter().cloned());
        }
    }
    let is_std_io = path.len() >= 2
        && matches!(path[0].as_str(), "std" | "core")
        && matches!(path[1].as_str(), "fs" | "net" | "env" | "process");
    let is_forbidden = path
        .first()
        .is_some_and(|root| fd.forbidden_io_crates.contains(root));
    let is_clock = path.len() >= 2
        && matches!(
            path[path.len() - 2].as_str(),
            "SystemTime" | "Instant" | "Utc" | "Local" | "OffsetDateTime"
        )
        && matches!(
            name,
            "now" | "now_utc" | "now_local" | "today" | "today_utc"
        );
    is_std_io || is_forbidden || is_clock
}

fn has_self_receiver(signature: &str) -> bool {
    let bytes = signature.as_bytes();
    let mut i = 0;
    let mut angles = 0usize;
    let mut open = None;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => angles += 1,
            b'>' if i == 0 || bytes[i - 1] != b'-' => angles = angles.saturating_sub(1),
            b'(' if angles == 0 => {
                open = Some(i + 1);
                break;
            }
            _ => {}
        }
        i += 1;
    }
    let Some(start) = open else {
        return false;
    };
    let rest = &signature[start..];
    let mut depth = 0usize;
    let mut first_param_end = rest.len();
    for (pos, ch) in rest.char_indices() {
        match ch {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' if depth == 0 => {
                first_param_end = pos;
                break;
            }
            ')' | ']' | '}' | '>' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                first_param_end = pos;
                break;
            }
            _ => {}
        }
    }
    let first = &rest[..first_param_end];
    let mut cur = 0;
    let fbytes = first.as_bytes();
    while cur < fbytes.len() {
        if fbytes[cur].is_ascii_alphabetic() || fbytes[cur] == b'_' {
            let word_start = cur;
            while cur < fbytes.len()
                && (fbytes[cur].is_ascii_alphanumeric() || fbytes[cur] == b'_')
            {
                cur += 1;
            }
            if &first[word_start..cur] == "self" {
                let tail = first[cur..].trim_start();
                if !tail.starts_with("::") {
                    return true;
                }
            }
        } else {
            cur += 1;
        }
    }
    false
}

fn crate_root_prefix(file: &str) -> &str {
    if let Some((prefix, _)) = file.split_once("/src/") {
        prefix
    } else if file.starts_with("src/") {
        ""
    } else {
        file.rsplit_once('/').map_or("", |(dir, _)| dir)
    }
}

fn can_reach_method(fd: &FileData, origin: &str, target: &FnNode, idx: &CallIndices) -> bool {
    let target_root = crate_root_prefix(&target.file);
    if crate_root_prefix(origin) == target_root {
        return true;
    }
    let Some(ty) = target.impl_target.as_deref() else {
        return false;
    };
    fd.imports.iter().any(|imp| {
        imp.local == ty
            && imp.path.first().is_some_and(|name| {
                idx.extern_crates
                    .get(&(fd.file.clone(), name.clone()))
                    .map_or_else(
                        || target_root.rsplit('/').next() == Some(name.as_str()),
                        |root| root == target_root,
                    )
            })
    })
}

fn resolve_path_call(
    fd: &FileData,
    at: usize,
    caller_scope: &[String],
    qual: &[String],
    name: &str,
    idx: &CallIndices,
) -> Option<usize> {
    let mut path = qual.to_vec();
    path.push(name.to_owned());
    if qual.is_empty() && binding_at(&fd.bindings, name, at).is_some() {
        return None;
    }
    if let Some(imp) = fd
        .imports
        .iter()
        .rev()
        .find(|imp| imp.scope.contains(&at) && path.first() == Some(&imp.local))
    {
        path.splice(..1, imp.path.iter().cloned());
        return idx.lookup_qualified(&fd.file, &path);
    }
    if qual.is_empty() {
        let mut scope = caller_scope.to_vec();
        loop {
            if fd.local_defs.contains(&(scope.clone(), name.to_owned())) {
                let mut full = scope;
                full.push(name.to_owned());
                return idx.lookup_qualified(&fd.file, &full);
            }
            if scope.pop().is_none() {
                break;
            }
        }
        if let Some(ids) = idx.by_file_free.get(&(fd.file.clone(), name.to_owned())) {
            if ids.len() == 1 {
                return Some(ids[0]);
            }
        }
    }
    if !matches!(qual.first().map(String::as_str), Some("crate" | "self" | "super")) {
        let mut local = caller_scope.to_vec();
        local.extend(path.iter().cloned());
        if let Some(id) = idx.lookup_qualified(&fd.file, &local) {
            return Some(id);
        }
    }
    let resolved = resolve_absolute(caller_scope, &path);
    if let Some(id) = idx.lookup_qualified(&fd.file, &resolved) {
        return Some(id);
    }
    let mut found = None;
    for imp in fd.imports.iter().filter(|imp| imp.local == "*" && imp.scope.contains(&at)) {
        let mut candidate = imp.path.clone();
        candidate.pop();
        candidate.extend(path.iter().cloned());
        if let Some(id) = idx.lookup_qualified(&fd.file, &candidate) {
            if found.is_some_and(|old| old != id) { return None; }
            found = Some(id);
        }
    }
    found
}

fn qualifier_before(s: &Syntax, mut i: usize) -> Vec<String> {
    let mut parts = Vec::new();
    while i >= 3 && s.text(i - 1) == ":" && s.text(i - 2) == ":" && is_ident(s.text(i - 3)) {
        i -= 3;
        parts.push(s.text(i).to_owned());
    }
    parts.reverse();
    parts
}

fn call_follows_syntax(s: &Syntax, mut i: usize) -> bool {
    if s.text(i) == ":" && s.text(i + 1) == ":" && s.text(i + 2) == "<" {
        let mut depth = 1usize;
        i += 3;
        while i < s.tokens.len() && depth > 0 {
            match s.text(i) {
                "<" => depth += 1,
                ">" if s.text(i.saturating_sub(1)) != "-" => depth -= 1,
                "(" | "[" | "{" => i = s.mate(i).unwrap_or(i),
                _ => {}
            }
            i += 1;
        }
    }
    s.text(i) == "("
}

pub(super) fn collect_called_names(s: &Syntax, body: Range<usize>) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for i in body {
        let word = s.text(i);
        if is_ident(word) && !is_rust_keyword(word) && call_follows_syntax(s, i + 1) {
            names.insert(word.to_owned());
        }
    }
    names
}

pub(super) fn attach_tests_and_types(
    files: &[FileData],
    nodes: &mut [FnNode],
    types: &[TypeDef],
    tests_index: &[(String, usize, String, BTreeSet<String>)],
) {
    let mut type_by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (idx, td) in types.iter().enumerate() {
        type_by_name.entry(td.name.as_str()).or_default().push(idx);
    }
    for fd in files {
        for (id, body) in &fd.fn_bodies {
            let mut seen = BTreeSet::new();
            let node = &nodes[*id];
            for word in node.signature.split(|c: char| !c.is_alphanumeric() && c != '_') {
                if let Some(ids) = type_by_name.get(word) {
                    if let Some(chosen) = pick_type(ids, types, &fd.file) {
                        seen.insert(chosen);
                    }
                }
            }
            for i in body.clone() {
                let w = fd.syntax.text(i);
                if w.starts_with(|c: char| c.is_ascii_uppercase()) {
                    if let Some(ids) = type_by_name.get(w) {
                        if let Some(chosen) = pick_type(ids, types, &fd.file) {
                            seen.insert(chosen);
                        }
                    }
                }
            }
            nodes[*id].referenced_types = seen.into_iter().collect();
        }
    }
    for node in nodes.iter_mut() {
        for (file, line, name, called) in tests_index {
            if called.contains(&node.name) {
                node.covering_tests.push(TestRef {
                    file: file.clone(),
                    line: *line,
                    name: name.clone(),
                    link: TestLink::NameMatch,
                });
            }
        }
    }
}

fn pick_type(ids: &[usize], types: &[TypeDef], same_file: &str) -> Option<usize> {
    if ids.len() == 1 {
        return Some(ids[0]);
    }
    ids.iter().copied().find(|&id| types[id].file == same_file)
}
