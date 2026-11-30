//! Compact and JSON renderers for `fplint graph` and `fplint context` enrichment.

use super::{EffectStatus, FnNode, ProjectGraph};
use crate::domain::{
    args::Format,
    json::{array, escape_json_str as quote, object},
};

pub struct ContextGraphInfo {
    pub effect_line: String,
    pub callers_line: Option<String>,
    pub callees_line: Option<String>,
    pub cross_file_types: Vec<String>,
}

/// Extract compact semantic-graph fields to enrich `fplint context FILE:LINE`.
pub fn context_info(graph: &ProjectGraph, file: &str, line: usize) -> Option<ContextGraphInfo> {
    let node = graph.find_at(file, line)?;
    let effect_line = match &node.effect_status {
        EffectStatus::Pure => "effects: pure".into(),
        EffectStatus::Direct(effs) => format!("effects: direct({})", effs.join(", ")),
        EffectStatus::Transitive { via, effect, .. } => {
            format!("effects: transitive({effect} via {})", via.join(" -> "))
        }
    };
    let callers_line = (!node.callers.is_empty()).then(|| {
        let items: Vec<_> = node
            .callers
            .iter()
            .take(4)
            .filter_map(|e| graph.nodes.get(e.target))
            .map(|c| format!("{}:{} {}", c.file, c.line, c.name))
            .collect();
        let extra = node.callers.len().saturating_sub(items.len());
        if extra > 0 {
            format!("callers: {}, +{extra}", items.join(", "))
        } else {
            format!("callers: {}", items.join(", "))
        }
    });
    let callees_line = (!node.callees.is_empty()).then(|| {
        let items: Vec<_> = node
            .callees
            .iter()
            .take(4)
            .filter_map(|e| graph.nodes.get(e.target))
            .map(|c| format!("{} [{}]", c.qualified_name, c.effect_status.short_tag()))
            .collect();
        let extra = node.callees.len().saturating_sub(items.len());
        if extra > 0 {
            format!("callees: {}, +{extra}", items.join(", "))
        } else {
            format!("callees: {}", items.join(", "))
        }
    });
    let cross_file_types = node
        .referenced_types
        .iter()
        .filter_map(|&idx| graph.types.get(idx))
        .filter(|td| td.file != file)
        .map(|td| {
            if td.variants.is_empty() {
                format!("type {}:{} {} {}", td.file, td.line, td.kind, td.name)
            } else {
                format!(
                    "type {}:{} {} {} {}",
                    td.file,
                    td.line,
                    td.kind,
                    td.name,
                    td.variants.join("|")
                )
            }
        })
        .collect();
    Some(ContextGraphInfo {
        effect_line,
        callers_line,
        callees_line,
        cross_file_types,
    })
}

pub fn render_overview(
    graph: &ProjectGraph,
    format: &Format,
    budget: usize,
    full: bool,
) -> String {
    let leaks = graph.transitive_pure_leaks();
    let (total, pure_count, direct_count, transitive_count, sealed_count) = graph.summary_counts();
    if *format == Format::Json {
        return render_overview_json(graph, &leaks);
    }
    let mut rows = vec![format!(
        "graph: {total} fns ({pure_count} pure, {direct_count} direct-effect, {transitive_count} transitive-effect, {} leaks, {sealed_count} sealed)",
        leaks.len()
    )];
    for leak in &leaks {
        rows.push(format!(
            "LEAK {}:{} {} -> {} [{}]",
            leak.file,
            leak.line,
            leak.caller,
            leak.chain.join(" -> "),
            leak.effect
        ));
    }
    let mut ranked: Vec<&FnNode> = graph.nodes.iter().collect();
    ranked.sort_by(|a, b| {
        (
            b.effect_status.is_impure(),
            b.callers.len(),
            b.callees.len(),
            &a.file,
            a.line,
        )
            .cmp(&(
                a.effect_status.is_impure(),
                a.callers.len(),
                a.callees.len(),
                &b.file,
                b.line,
            ))
    });
    for node in ranked {
        let mut tags = Vec::new();
        if node.is_pure_path {
            tags.push("PURE-DIR".to_owned());
        }
        tags.push(node.effect_status.short_tag());
        if node.is_sealed {
            tags.push("SEALED".to_owned());
        }
        rows.push(format!(
            "{}:{} {} [{}] in={} out={}",
            node.file,
            node.line,
            node.qualified_name,
            tags.join(" "),
            node.callers.len(),
            node.callees.len()
        ));
    }
    apply_line_budget(rows, budget, full)
}

pub fn render_target(
    graph: &ProjectGraph,
    query: &str,
    format: &Format,
    budget: usize,
    full: bool,
) -> Result<String, String> {
    let matched: Vec<&FnNode> = if let Some((file, line_str)) = query.rsplit_once(':') {
        let line = line_str
            .parse::<usize>()
            .map_err(|_| format!("invalid line in `{query}`"))?;
        let norm = file.replace('\\', "/");
        graph
            .find_at(&norm, line)
            .into_iter()
            .collect()
    } else {
        graph.find_symbol(query)
    };
    if matched.is_empty() {
        return Err(format!("no function matching `{query}`"));
    }
    if *format == Format::Json {
        return Ok(array(&matched, |n| node_json(graph, n)));
    }
    let mut rows = Vec::new();
    for node in matched {
        rows.push(format!(
            "{}:{} {}{}",
            node.file,
            node.line,
            node.signature,
            if node.is_sealed { " [SEALED]" } else { "" }
        ));
        rows.push(format!(
            "  zone: {} | effect: {}",
            if node.is_pure_path { "PURE" } else { "SHELL" },
            node.effect_status.short_tag()
        ));
        for edge in &node.callers {
            if let Some(c) = graph.nodes.get(edge.target) {
                rows.push(format!(
                    "  <- {}:{} {} [{}]",
                    c.file,
                    edge.line,
                    c.qualified_name,
                    c.effect_status.short_tag()
                ));
            }
        }
        for edge in &node.callees {
            if let Some(c) = graph.nodes.get(edge.target) {
                rows.push(format!(
                    "  -> {}:{} {} [{}]",
                    c.file,
                    c.line,
                    c.qualified_name,
                    c.effect_status.short_tag()
                ));
            }
        }
        for &t_idx in &node.referenced_types {
            if let Some(td) = graph.types.get(t_idx) {
                rows.push(format!("  type {}:{} {} {}", td.file, td.line, td.kind, td.name));
            }
        }
        for test in &node.covering_tests {
            rows.push(format!("  test {}:{} {}", test.file, test.line, test.name));
        }
        for ob in &node.open_obligations {
            rows.push(format!("  open {ob}"));
        }
    }
    Ok(apply_line_budget(rows, budget, full))
}

fn apply_line_budget(rows: Vec<String>, budget: usize, full: bool) -> String {
    if full {
        return rows.join("\n");
    }
    let limit = budget.max(40) * 4;
    let mut accepted = Vec::new();
    let mut used = 0usize;
    let total = rows.len();
    for row in rows {
        let extra = row.len() + usize::from(!accepted.is_empty());
        if !accepted.is_empty() && used + extra > limit {
            break;
        }
        used += extra;
        accepted.push(row);
    }
    let omitted = total.saturating_sub(accepted.len());
    if omitted > 0 {
        accepted.push(format!("... (+{omitted} rows; pass --full or larger --budget)"));
    }
    accepted.join("\n")
}

fn render_overview_json(graph: &ProjectGraph, leaks: &[super::TransitiveLeak]) -> String {
    let (total, pure_count, direct_count, transitive_count, sealed_count) = graph.summary_counts();
    object!(
        total => total.to_string(),
        pure => pure_count.to_string(),
        direct_effect => direct_count.to_string(),
        transitive_effect => transitive_count.to_string(),
        sealed => sealed_count.to_string(),
        leaks => array(leaks, |l| object!(
            file => quote(&l.file),
            line => l.line.to_string(),
            caller => quote(&l.caller),
            callee => quote(&l.callee),
            effect => quote(&l.effect),
            chain => array(&l.chain, |s| quote(s))
        )),
        nodes => array(&graph.nodes, |n| node_json(graph, n))
    )
}

fn node_json(graph: &ProjectGraph, n: &FnNode) -> String {
    let callers: Vec<_> = n
        .callers
        .iter()
        .filter_map(|e| graph.nodes.get(e.target).map(|c| (c, e.line)))
        .collect();
    let callees: Vec<_> = n
        .callees
        .iter()
        .filter_map(|e| graph.nodes.get(e.target).map(|c| (c, e.line)))
        .collect();
    object!(
        file => quote(&n.file),
        line => n.line.to_string(),
        name => quote(&n.name),
        qualified_name => quote(&n.qualified_name),
        signature => quote(&n.signature),
        pure_path => n.is_pure_path.to_string(),
        sealed => n.is_sealed.to_string(),
        effect => quote(&n.effect_status.short_tag()),
        callers => array(&callers, |(c, line)| object!(
            file => quote(&c.file),
            line => line.to_string(),
            name => quote(&c.qualified_name)
        )),
        callees => array(&callees, |(c, line)| object!(
            file => quote(&c.file),
            line => line.to_string(),
            name => quote(&c.qualified_name),
            effect => quote(&c.effect_status.short_tag())
        )),
        tests => array(&n.covering_tests, |t| object!(
            file => quote(&t.file),
            line => t.line.to_string(),
            name => quote(&t.name)
        ))
    )
}
