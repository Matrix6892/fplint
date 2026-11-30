//! Cross-file semantic call & effect graph for Transformer-native reconnaissance
//! and P6 transitive effect leak detection (`pure-transitive-effect`).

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
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectStatus {
    Pure,
    Direct(Vec<String>),
    Transitive {
        via: Vec<String>,
        effect: String,
        target_file: String,
        target_line: usize,
    },
}

impl EffectStatus {
    pub fn is_impure(&self) -> bool {
        !matches!(self, Self::Pure)
    }

    pub fn short_tag(&self) -> String {
        match self {
            Self::Pure => "PURE".into(),
            Self::Direct(effs) => format!("EFFECT:{}", effs.join(",")),
            Self::Transitive { effect, via, .. } => {
                let first = via.first().map_or("?", String::as_str);
                format!("TRANSITIVE:{effect} via {first}")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CallEdge {
    pub target: usize,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TestRef {
    pub file: String,
    pub line: usize,
    pub name: String,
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

#[derive(Debug, Clone)]
pub struct FnNode {
    pub id: usize,
    pub file: String,
    pub module_path: Vec<String>,
    pub impl_target: Option<String>,
    pub name: String,
    pub qualified_name: String,
    pub signature: String,
    pub line: usize,
    pub end_line: usize,
    pub is_pub: bool,
    pub is_pure_path: bool,
    pub is_sealed: bool,
    pub open_obligations: Vec<String>,
    pub direct_effects: Vec<(usize, String)>,
    pub callees: Vec<CallEdge>,
    pub callers: Vec<CallEdge>,
    pub covering_tests: Vec<TestRef>,
    pub referenced_types: Vec<usize>,
    pub effect_status: EffectStatus,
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

#[derive(Debug, Default)]
pub struct ProjectGraph {
    pub nodes: Vec<FnNode>,
    pub types: Vec<TypeDef>,
}

impl ProjectGraph {
    pub fn build(
        sources: &[(String, String)],
        pure: &PureConfig,
        manifest: &SealManifest,
    ) -> Self {
        let mut graph = index::index_project(sources, pure, manifest);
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
                match &callee.effect_status {
                    EffectStatus::Pure => {}
                    EffectStatus::Direct(effs) => {
                        if let Some(effect) = effs.first() {
                            leaks.push(TransitiveLeak {
                                file: node.file.clone(),
                                line: edge.line,
                                caller: node.qualified_name.clone(),
                                callee: callee.qualified_name.clone(),
                                effect: effect.clone(),
                                chain: vec![callee.qualified_name.clone()],
                            });
                        }
                    }
                    EffectStatus::Transitive { via, effect, .. } => {
                        let mut chain = vec![callee.qualified_name.clone()];
                        chain.extend(via.iter().cloned());
                        leaks.push(TransitiveLeak {
                            file: node.file.clone(),
                            line: edge.line,
                            caller: node.qualified_name.clone(),
                            callee: callee.qualified_name.clone(),
                            effect: effect.clone(),
                            chain,
                        });
                    }
                }
            }
        }
        leaks.sort_by(|a, b| {
            (&a.file, a.line, &a.callee, &a.effect).cmp(&(&b.file, b.line, &b.callee, &b.effect))
        });
        leaks.dedup_by(|a, b| a.file == b.file && a.line == b.line && a.callee == b.callee);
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

    pub fn summary_counts(&self) -> (usize, usize, usize, usize, usize) {
        let total = self.nodes.len();
        let mut pure_count = 0usize;
        let mut direct_count = 0usize;
        let mut transitive_count = 0usize;
        let mut sealed_count = 0usize;
        for n in &self.nodes {
            if n.is_sealed {
                sealed_count += 1;
            }
            match n.effect_status {
                EffectStatus::Pure => pure_count += 1,
                EffectStatus::Direct(_) => direct_count += 1,
                EffectStatus::Transitive { .. } => transitive_count += 1,
            }
        }
        (total, pure_count, direct_count, transitive_count, sealed_count)
    }
}

/// Deterministic shortest-path fixed-point propagation of direct effects across callers.
fn propagate_effects(nodes: &mut [FnNode]) {
    for node in nodes.iter_mut() {
        if !node.direct_effects.is_empty() {
            let unique: Vec<String> = node
                .direct_effects
                .iter()
                .map(|(_, e)| e.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            node.effect_status = EffectStatus::Direct(unique);
        }
    }
    loop {
        let mut updates: Vec<(usize, EffectStatus)> = Vec::new();
        for node in nodes.iter() {
            if node.effect_status.is_impure() {
                continue;
            }
            if let Some(status) = best_transitive_status(node, nodes) {
                updates.push((node.id, status));
            }
        }
        if updates.is_empty() {
            break;
        }
        for (id, status) in updates {
            if let Some(slot) = nodes.get_mut(id) {
                slot.effect_status = status;
            }
        }
    }
}

fn best_transitive_status(node: &FnNode, all: &[FnNode]) -> Option<EffectStatus> {
    let mut best: Option<(usize, String, EffectStatus)> = None;
    for edge in &node.callees {
        let callee = all.get(edge.target)?;
        if callee.id == node.id {
            continue;
        }
        let candidate = match &callee.effect_status {
            EffectStatus::Pure => continue,
            EffectStatus::Direct(effs) => {
                let effect = effs.first()?.clone();
                let line = callee
                    .direct_effects
                    .first()
                    .map_or(callee.line, |(l, _)| *l);
                EffectStatus::Transitive {
                    via: vec![callee.qualified_name.clone()],
                    effect,
                    target_file: callee.file.clone(),
                    target_line: line,
                }
            }
            EffectStatus::Transitive {
                via,
                effect,
                target_file,
                target_line,
            } => {
                if via.contains(&node.qualified_name) || via.len() >= 8 {
                    continue;
                }
                let mut chain = vec![callee.qualified_name.clone()];
                chain.extend(via.iter().cloned());
                EffectStatus::Transitive {
                    via: chain,
                    effect: effect.clone(),
                    target_file: target_file.clone(),
                    target_line: *target_line,
                }
            }
        };
        let depth = match &candidate {
            EffectStatus::Transitive { via, .. } => via.len(),
            EffectStatus::Pure | EffectStatus::Direct(_) => usize::MAX,
        };
        let key = (depth, callee.qualified_name.clone());
        if best
            .as_ref()
            .is_none_or(|(d, q, _)| key < (*d, q.clone()))
        {
            best = Some((key.0, key.1, candidate));
        }
    }
    best.map(|(_, _, status)| status)
}
