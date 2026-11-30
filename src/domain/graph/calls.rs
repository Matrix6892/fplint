//! Precision-first cross-file call resolution, covering tests, and referenced types.

use super::{
    index::FileData,
    scopes::{is_ident, resolve_absolute},
    CallEdge, FnNode, TestRef, TypeDef,
};
use crate::domain::diff::syntax::Syntax;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

/// Common std/trait method names that must never be guessed across unrelated receivers.
const COMMON_METHODS: &[&str] = &[
    "new", "default", "from", "into", "try_from", "try_into", "clone", "len", "is_empty",
    "push", "pop", "get", "get_mut", "insert", "remove", "contains", "iter", "into_iter",
    "map", "filter", "collect", "next", "unwrap", "expect", "ok", "err", "as_str", "as_ref",
    "to_string", "to_owned", "fmt", "eq", "cmp", "hash", "drop", "read", "write", "run",
    "parse", "build", "check", "start", "end", "first", "last", "sort", "dedup", "extend",
    "clear", "drain", "retain", "split", "trim", "join", "lines", "chars", "bytes",
    "create", "create_new", "open", "append", "truncate", "write_all", "flush",
    "read_to_string", "read_to_end", "lock", "try_lock", "unlock", "send", "try_send",
    "recv", "try_recv", "spawn", "wait", "kill", "status", "output", "arg", "args",
    "env", "envs", "current_dir", "stdin", "stdout", "stderr", "exists", "is_file",
    "is_dir", "metadata", "set_permissions", "mode", "set_mode", "is_some", "is_none",
    "is_ok", "is_err", "ok_or", "ok_or_else", "map_err", "and_then", "or_else",
    "unwrap_or", "unwrap_or_else", "unwrap_or_default", "as_deref", "as_bytes",
    "as_slice", "into_inner", "get_or_init", "fetch_add", "fetch_sub", "load", "store",
    "compare_exchange", "min", "max", "clamp", "starts_with", "ends_with",
    "strip_prefix", "strip_suffix", "replace", "find", "position", "any", "all",
    "fold", "zip", "enumerate", "take", "skip", "rev", "cloned", "copied",
];

struct CallIndices {
    by_qualified: BTreeMap<Vec<String>, Vec<usize>>,
    by_file_free: BTreeMap<(String, String), Vec<usize>>,
    by_file_impl: BTreeMap<(String, String, String), usize>,
    methods_by_name: BTreeMap<String, Vec<usize>>,
}

impl CallIndices {
    fn build(nodes: &[FnNode]) -> Self {
        let mut idx = Self {
            by_qualified: BTreeMap::new(),
            by_file_free: BTreeMap::new(),
            by_file_impl: BTreeMap::new(),
            methods_by_name: BTreeMap::new(),
        };
        for n in nodes {
            let mut key = n.module_path.clone();
            if let Some(ty) = &n.impl_target {
                key.push(ty.clone());
                idx.by_file_impl
                    .insert((n.file.clone(), ty.clone(), n.name.clone()), n.id);
                if has_self_receiver(&n.signature) {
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
            idx.by_qualified.entry(key).or_default().push(n.id);
        }
        idx
    }

    fn lookup_qualified(&self, path: &[String]) -> Option<usize> {
        if let Some(ids) = self.by_qualified.get(path) {
            if ids.len() == 1 {
                return Some(ids[0]);
            }
        }
        if path.len() >= 2 {
            if let Some(ids) = self.by_qualified.get(&path[1..]) {
                if ids.len() == 1 {
                    return Some(ids[0]);
                }
            }
        }
        None
    }
}

pub(super) fn resolve_calls(files: &[FileData], nodes: &mut [FnNode]) {
    let idx = CallIndices::build(nodes);
    let mut edges: Vec<(usize, usize, usize)> = Vec::new();
    for fd in files {
        for (caller_id, body) in &fd.fn_bodies {
            let caller_impl = nodes[*caller_id].impl_target.clone();
            let caller_scope = nodes[*caller_id].module_path.clone();
            for (target, line) in scan_body_calls(
                fd,
                body.clone(),
                &caller_scope,
                caller_impl.as_deref(),
                nodes,
                &idx,
            ) {
                if target != *caller_id {
                    edges.push((*caller_id, target, line));
                }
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
    nodes: &[FnNode],
    idx: &CallIndices,
) -> Vec<(usize, usize)> {
    let s = &fd.syntax;
    let mut hits = Vec::new();
    for i in body {
        if s.excluded.get(i) != Some(&false) {
            continue;
        }
        let name = s.text(i);
        if !is_ident(name) || !call_follows_syntax(s, i + 1) {
            continue;
        }
        if i > 0 && matches!(s.text(i - 1), "fn" | "struct" | "enum" | "trait") {
            continue;
        }
        let line = s.tokens[i].line;
        if i > 0 && s.text(i - 1) == "." {
            if i >= 2 && s.text(i - 2) == "self" {
                if let Some(ty) = caller_impl {
                    if let Some(&target) =
                        idx.by_file_impl
                            .get(&(fd.file.clone(), ty.to_owned(), name.to_owned()))
                    {
                        hits.push((target, line));
                    }
                }
            } else if !COMMON_METHODS.contains(&name) {
                if let Some(ids) = idx.methods_by_name.get(name) {
                    if ids.len() == 1 {
                        if let Some(target_node) = nodes.get(ids[0]) {
                            if can_reach_method(fd, target_node) {
                                hits.push((ids[0], line));
                            }
                        }
                    }
                }
            }
            continue;
        }
        let qual = qualifier_before(s, i);
        if qual.as_slice() == ["Self"] {
            if let Some(ty) = caller_impl {
                if let Some(&target) =
                    idx.by_file_impl
                        .get(&(fd.file.clone(), ty.to_owned(), name.to_owned()))
                {
                    hits.push((target, line));
                }
            }
            continue;
        }
        if let Some(target) = resolve_path_call(fd, i, caller_scope, &qual, name, idx) {
            hits.push((target, line));
        }
    }
    hits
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

fn can_reach_method(fd: &FileData, target: &FnNode) -> bool {
    if crate_root_prefix(&fd.file) == crate_root_prefix(&target.file) {
        return true;
    }
    let Some(ty) = target.impl_target.as_deref() else {
        return false;
    };
    fd.syntax.tokens.iter().any(|tok| tok.text == ty)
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
    if let Some(imp) = fd
        .imports
        .iter()
        .rev()
        .find(|imp| imp.scope.contains(&at) && path.first() == Some(&imp.local))
    {
        path.splice(..1, imp.path.iter().cloned());
        return idx.lookup_qualified(&path);
    }
    if qual.is_empty() {
        if fd
            .bindings
            .iter()
            .any(|(b, r)| b == name && r.contains(&at))
        {
            return None;
        }
        let mut scope = caller_scope.to_vec();
        loop {
            if fd.local_defs.contains(&(scope.clone(), name.to_owned())) {
                let mut full = scope;
                full.push(name.to_owned());
                return idx.lookup_qualified(&full);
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
        for imp in fd
            .imports
            .iter()
            .filter(|imp| imp.local == "*" && imp.scope.contains(&at))
        {
            if let Some(prefix) = imp.path.strip_suffix(&["*".to_owned()]) {
                let mut candidate = prefix.to_vec();
                candidate.push(name.to_owned());
                if let Some(id) = idx.lookup_qualified(&candidate) {
                    return Some(id);
                }
            }
        }
        return None;
    }
    let resolved = resolve_absolute(caller_scope, &path);
    idx.lookup_qualified(&resolved)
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
        if is_ident(word) && call_follows_syntax(s, i + 1) {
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
