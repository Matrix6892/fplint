//! Cross-file semantic call & effect graph for reconnaissance
//! and P6 transitive effect leak detection (`pure-transitive-effect`).
//!
//! Policy status (`PolicyStatus`) and observed call effects (`EffectObservations`)
//! are kept strictly orthogonal so unresolved calls and known effects are never
//! dropped or disguised as proven purity.

mod calls;
mod index;
pub mod render;
mod scopes;
#[cfg(test)]
mod tests;

use super::{
    config::PureConfig,
    report::Principle,
    rules::Hit,
    seal::SealManifest,
};
use std::collections::BTreeMap;

/// Policy dimension: what static boundary applies to this module/crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyStatus {
    /// Crate checked by compiler/Clippy ambient-API policy and dependency allowlist.
    AmbientPolicyChecked,
    /// File matches `pure_dirs` without compiler-enforced crate boundaries.
    PathHeuristic,
    /// Ordinary / shell module.
    Unconstrained,
}

impl PolicyStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::AmbientPolicyChecked => "ambient-policy-checked",
            Self::PathHeuristic => "path-heuristic",
            Self::Unconstrained => "unconstrained",
        }
    }
}

/// Signal tier for an unresolved call: JSON keeps both; compact surfaces `High` and folds `Low`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnresolvedTier {
    High,
    Low,
}

impl UnresolvedTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Low => "low",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnresolvedCall {
    pub line: usize,
    pub expr: String,
    pub reason: String,
    pub tier: UnresolvedTier,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitiveEffect {
    pub via: Vec<String>,
    pub effect: String,
    pub target_file: String,
    pub target_line: usize,
}

/// Call-effect dimension: preserves direct effects, transitive chains, and unresolved calls together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectObservations {
    pub direct: Vec<(usize, String)>,
    pub transitive: Vec<TransitiveEffect>,
    pub unresolved: Vec<UnresolvedCall>,
}

impl EffectObservations {
    pub fn has_known_effect(&self) -> bool {
        !self.direct.is_empty() || !self.transitive.is_empty()
    }

    pub fn has_any_unresolved(&self) -> bool {
        !self.unresolved.is_empty()
    }

    pub fn has_surfaced_unresolved(&self) -> bool {
        self.unresolved
            .iter()
            .any(|u| u.tier == UnresolvedTier::High)
    }

    pub fn surfaced_unresolved(&self) -> Vec<&UnresolvedCall> {
        self.unresolved
            .iter()
            .filter(|u| u.tier == UnresolvedTier::High)
            .collect()
    }

    pub fn low_unresolved_count(&self) -> usize {
        self.unresolved
            .iter()
            .filter(|u| u.tier == UnresolvedTier::Low)
            .count()
    }

    pub fn direct_names(&self) -> Vec<String> {
        self.direct_by_effect().into_keys().collect()
    }

    /// Map each distinct direct effect name to its earliest source line.
    pub fn direct_by_effect(&self) -> BTreeMap<String, usize> {
        let mut by_effect = BTreeMap::new();
        for &(line, ref eff) in &self.direct {
            by_effect
                .entry(eff.clone())
                .and_modify(|cur: &mut usize| *cur = (*cur).min(line))
                .or_insert(line);
        }
        by_effect
    }

    pub fn short_tag(&self) -> String {
        let mut parts = Vec::new();
        if !self.direct.is_empty() {
            parts.push(format!("EFFECT:{}", self.direct_names().join(",")));
        } else if !self.transitive.is_empty() {
            let names: Vec<&str> = self.transitive.iter().map(|t| t.effect.as_str()).collect();
            let first = self
                .transitive
                .first()
                .and_then(|t| t.via.first())
                .map_or("?", String::as_str);
            parts.push(format!("TRANSITIVE:{} via {first}", names.join(",")));
        }
        let surfaced = self.surfaced_unresolved();
        if let Some(first) = surfaced.first() {
            if surfaced.len() == 1 {
                parts.push(format!("UNKNOWN({}@:{})", first.expr, first.line));
            } else {
                parts.push(format!(
                    "UNKNOWN({}@:{}, +{})",
                    first.expr,
                    first.line,
                    surfaced.len() - 1
                ));
            }
        }
        if parts.is_empty() {
            "NO-DETECTED-IO".into()
        } else {
            parts.join(" + ")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CallEdge {
    pub target: usize,
    pub line: usize,
}

/// Provenance of the link between a test and a symbol (three distinct questions, never collapsed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TestLink {
    NameMatch,
    PatchDifferential,
    SymbolKilledMutant,
}

impl TestLink {
    pub fn label(self) -> &'static str {
        match self {
            Self::NameMatch => "name-match",
            Self::PatchDifferential => "patch-differential",
            Self::SymbolKilledMutant => "symbol-killed-mutant",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TestRef {
    pub file: String,
    pub line: usize,
    pub name: String,
    pub link: TestLink,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDef {
    pub file: String,
    pub line: usize,
    pub kind: String,
    pub name: String,
    pub variants: Vec<String>,
    pub module_path: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ReturnType {
    Nominal(String),
    ResultOk(String),
}

#[derive(Debug, Clone)]
pub struct FnNode {
    pub id: usize,
    pub file: String,
    pub module_path: Vec<String>,
    pub impl_target: Option<String>,
    pub name: String,
    pub qualified_name: String,
    pub signature: String,
    return_type: Option<ReturnType>,
    pub line: usize,
    pub end_line: usize,
    pub is_pub: bool,
    pub is_pure_path: bool,
    pub policy_status: PolicyStatus,
    pub is_sealed: bool,
    pub open_obligations: Vec<String>,
    pub callees: Vec<CallEdge>,
    pub callers: Vec<CallEdge>,
    pub covering_tests: Vec<TestRef>,
    pub referenced_types: Vec<usize>,
    pub effects: EffectObservations,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitiveLeak {
    pub file: String,
    pub line: usize,
    pub caller: String,
    pub callee: String,
    pub effect: String,
    pub chain: Vec<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GraphSummary {
    pub total: usize,
    pub no_detected_io: usize,
    pub direct_effect: usize,
    pub transitive_effect: usize,
    pub with_any_unresolved: usize,
    pub with_surfaced_unresolved: usize,
    pub sealed: usize,
}

#[derive(Debug, Default)]
pub struct ProjectGraph {
    pub nodes: Vec<FnNode>,
    pub types: Vec<TypeDef>,
}

/// (Source file, Cargo extern name) -> source prefix for the indexed library.
pub type CrateImports = BTreeMap<(String, String), String>;

impl ProjectGraph {
    pub fn build(
        sources: &[(String, String)],
        pure: &PureConfig,
        manifest: &SealManifest,
    ) -> Self {
        Self::with_imports(sources, pure, manifest, &CrateImports::new())
    }

    pub fn with_imports(
        sources: &[(String, String)], pure: &PureConfig, manifest: &SealManifest, imports: &CrateImports,
    ) -> Self {
        let mut graph = index::index_project(sources, pure, manifest, imports);
        propagate_effects(&mut graph.nodes);
        graph
    }

    pub fn find_at(&self, file: &str, line: usize) -> Option<&FnNode> {
        self.nodes
            .iter()
            .rev()
            .find(|n| n.file == file && (n.line..=n.end_line).contains(&line))
    }

    pub fn find_symbol(&self, query: &str) -> Vec<&FnNode> {
        let exact: Vec<_> = self
            .nodes
            .iter()
            .filter(|n| n.qualified_name == query || n.name == query)
            .collect();
        if !exact.is_empty() {
            return exact;
        }
        let suffix = format!("::{query}");
        self.nodes
            .iter()
            .filter(|n| n.qualified_name.ends_with(&suffix))
            .collect()
    }

    /// Pure-path functions that invoke a non-pure function with direct or transitive effects.
    pub fn transitive_pure_leaks(&self) -> Vec<TransitiveLeak> {
        let mut leaks = Vec::new();
        for node in &self.nodes {
            if !node.is_pure_path {
                continue;
            }
            for edge in &node.callees {
                let Some(callee) = self.nodes.get(edge.target) else {
                    continue;
                };
                if callee.is_pure_path {
                    continue;
                }
                let direct_map = callee.effects.direct_by_effect();
                for effect in direct_map.keys() {
                    leaks.push(TransitiveLeak {
                        file: node.file.clone(),
                        line: edge.line,
                        caller: node.qualified_name.clone(),
                        callee: callee.qualified_name.clone(),
                        effect: effect.clone(),
                        chain: vec![callee.qualified_name.clone()],
                    });
                }
                for tr in &callee.effects.transitive {
                    if direct_map.contains_key(&tr.effect) {
                        continue;
                    }
                    let mut chain = vec![callee.qualified_name.clone()];
                    chain.extend(tr.via.iter().cloned());
                    leaks.push(TransitiveLeak {
                        file: node.file.clone(),
                        line: edge.line,
                        caller: node.qualified_name.clone(),
                        callee: callee.qualified_name.clone(),
                        effect: tr.effect.clone(),
                        chain,
                    });
                }
            }
        }
        leaks.sort_by(|a, b| {
            (&a.file, a.line, &a.callee, &a.effect).cmp(&(&b.file, b.line, &b.callee, &b.effect))
        });
        leaks.dedup_by(|a, b| {
            a.file == b.file && a.line == b.line && a.callee == b.callee && a.effect == b.effect
        });
        leaks
    }

    pub(crate) fn leak_hits_by_file(&self) -> BTreeMap<String, Vec<Hit>> {
        let mut by_file: BTreeMap<String, Vec<Hit>> = BTreeMap::new();
        for leak in self.transitive_pure_leaks() {
            let path_chain = leak.chain.join(" -> ");
            by_file.entry(leak.file).or_default().push(Hit {
                line: leak.line,
                rule: "pure-transitive-effect",
                principle: Principle::P6,
                hint: format!(
                    "транзитивный эффект `{}` через `{path_chain}` в чистом коде → передай данные аргументом или вынеси вызов в shell",
                    leak.effect
                ),
            });
        }
        by_file
    }

    pub fn summary(&self) -> GraphSummary {
        let mut s = GraphSummary {
            total: self.nodes.len(),
            ..GraphSummary::default()
        };
        for n in &self.nodes {
            if n.is_sealed {
                s.sealed += 1;
            }
            if !n.effects.direct.is_empty() {
                s.direct_effect += 1;
            } else if !n.effects.transitive.is_empty() {
                s.transitive_effect += 1;
            } else if !n.effects.has_surfaced_unresolved() {
                s.no_detected_io += 1;
            }
            if n.effects.has_any_unresolved() {
                s.with_any_unresolved += 1;
            }
            if n.effects.has_surfaced_unresolved() {
                s.with_surfaced_unresolved += 1;
            }
        }
        s
    }
}

/// Deterministic shortest-path fixed-point propagation of all distinct direct effects
/// together with their exact coordinates. Preserves `direct` and `unresolved` observations.
fn propagate_effects(nodes: &mut [FnNode]) {
    let mut by_node: Vec<BTreeMap<String, TransitiveEffect>> = vec![BTreeMap::new(); nodes.len()];
    loop {
        let mut changed = false;
        for id in 0..nodes.len() {
            let candidates = collect_transitive_candidates(&nodes[id], nodes, &by_node);
            let slot = &mut by_node[id];
            for cand in candidates {
                let replace = slot
                    .get(&cand.effect)
                    .is_none_or(|cur| transitive_rank(&cand) < transitive_rank(cur));
                if replace {
                    slot.insert(cand.effect.clone(), cand);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    for (node, map) in nodes.iter_mut().zip(by_node) {
        node.effects.transitive = map.into_values().collect();
    }
}

fn transitive_rank(tr: &TransitiveEffect) -> (usize, &[String], &str, usize) {
    (
        tr.via.len(),
        tr.via.as_slice(),
        tr.target_file.as_str(),
        tr.target_line,
    )
}

fn collect_transitive_candidates(
    node: &FnNode,
    all: &[FnNode],
    by_node: &[BTreeMap<String, TransitiveEffect>],
) -> Vec<TransitiveEffect> {
    let mut out = Vec::new();
    for edge in &node.callees {
        let Some(callee) = all.get(edge.target) else {
            continue;
        };
        if callee.id == node.id {
            continue;
        }
        for (effect, line) in callee.effects.direct_by_effect() {
            out.push(TransitiveEffect {
                via: vec![callee.qualified_name.clone()],
                effect,
                target_file: callee.file.clone(),
                target_line: line,
            });
        }
        for tr in by_node[callee.id].values() {
            if tr.via.contains(&node.qualified_name) {
                continue;
            }
            let mut chain = vec![callee.qualified_name.clone()];
            chain.extend(tr.via.iter().cloned());
            out.push(TransitiveEffect {
                via: chain,
                effect: tr.effect.clone(),
                target_file: tr.target_file.clone(),
                target_line: tr.target_line,
            });
        }
    }
    out
}
