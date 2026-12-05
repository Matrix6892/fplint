//! Compact and JSON renderers for `fplint graph` and `fplint context` enrichment.

use super::{FnNode, ProjectGraph, UnresolvedTier};
use crate::domain::{
    args::Format,
    json::{array, escape_json_str as quote, object},
};

pub struct ContextGraphInfo {
    pub policy_line: String,
    pub effect_lines: Vec<String>,
    pub callers_line: Option<String>,
    pub callees_line: Option<String>,
    pub cross_file_types: Vec<String>,
}

/// Extract compact semantic-graph fields to enrich `fplint context FILE:LINE`.
pub fn context_info(graph: &ProjectGraph, file: &str, line: usize) -> Option<ContextGraphInfo> {
    let node = graph.find_at(file, line)?;
    let policy_line = format!("policy: {}", node.policy_status.label());
    let mut effect_lines = Vec::new();
    if !node.effects.direct.is_empty() {
        effect_lines.push(format!(
            "effects: direct({})",
            node.effects.direct_names().join(", ")
        ));
    }
    for tr in node.effects.transitive.iter().take(3) {
        effect_lines.push(format!(
            "effects: transitive({} via {} at {}:{})",
            tr.effect,
            tr.via.join(" -> "),
            tr.target_file,
            tr.target_line
        ));
    }
    if node.effects.transitive.len() > 3 {
        effect_lines.push(format!(
            "effects: +{} more transitive effects",
            node.effects.transitive.len() - 3
        ));
    }
    let surfaced = node.effects.surfaced_unresolved();
    for u in surfaced.iter().take(3) {
        effect_lines.push(format!(
            "unknown: {}:{} {} ({})",
            node.file, u.line, u.expr, u.reason
        ));
    }
    if surfaced.len() > 3 {
        effect_lines.push(format!("unknown: +{} more unresolved calls", surfaced.len() - 3));
    }
    let low = node.effects.low_unresolved_count();
    if effect_lines.is_empty() {
        effect_lines.push("effects: no-detected-io (heuristic)".into());
    }
    if low > 0 {
        effect_lines.push(format!("folded-low-signal: {low} unresolved calls"));
    }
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
            .map(|c| format!("{} [{}]", c.qualified_name, c.effects.short_tag()))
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
        policy_line,
        effect_lines,
        callers_line,
        callees_line,
        cross_file_types,
    })
}

fn pct_tenths(part: usize, total: usize) -> String {
    let tenths = part.saturating_mul(1000).checked_div(total).unwrap_or(0);
    format!("{}.{}", tenths / 10, tenths % 10)
}

pub fn render_overview(
    graph: &ProjectGraph,
    format: &Format,
    budget: usize,
    full: bool,
) -> String {
    let leaks = graph.transitive_pure_leaks();
    let s = graph.summary();
    if *format == Format::Json {
        return render_overview_json(graph, &leaks);
    }
    let surfaced_pct = pct_tenths(s.with_surfaced_unresolved, s.total);
    let any_pct = pct_tenths(s.with_any_unresolved, s.total);
    let mut rows = vec![format!(
        "graph: {} fns ({} no-detected-io, {} direct-effect, {} transitive-effect, {} surfaced-unknown [{surfaced_pct}%], {} any-unresolved [{any_pct}%], {} leaks, {} sealed)",
        s.total,
        s.no_detected_io,
        s.direct_effect,
        s.transitive_effect,
        s.with_surfaced_unresolved,
        s.with_any_unresolved,
        leaks.len(),
        s.sealed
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
            b.effects.has_known_effect(),
            b.effects.has_surfaced_unresolved(),
            b.callers.len(),
            b.callees.len(),
            &a.file,
            a.line,
        )
            .cmp(&(
                a.effects.has_known_effect(),
                a.effects.has_surfaced_unresolved(),
                a.callers.len(),
                a.callees.len(),
                &b.file,
                b.line,
            ))
    });
    for node in ranked {
        let mut tags = Vec::new();
        if node.is_pure_path {
            tags.push("PURE-DIR-HEURISTIC".to_owned());
        }
        tags.push(node.effects.short_tag());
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
        graph.find_at(&norm, line).into_iter().collect()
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
        push_target_rows(graph, node, &mut rows);
    }
    Ok(apply_line_budget(rows, budget, full))
}

fn push_target_rows(graph: &ProjectGraph, node: &FnNode, rows: &mut Vec<String>) {
    rows.push(format!(
        "{}:{} {}{}",
        node.file,
        node.line,
        node.signature,
        if node.is_sealed { " [SEALED]" } else { "" }
    ));
    rows.push(format!(
        "  policy: {} | effects: {}",
        node.policy_status.label(),
        node.effects.short_tag()
    ));
    for (line, eff) in &node.effects.direct {
        rows.push(format!("  direct {}:{} {eff}", node.file, line));
    }
    for tr in &node.effects.transitive {
        rows.push(format!(
            "  transitive {} via {} ({}:{})",
            tr.effect,
            tr.via.join(" -> "),
            tr.target_file,
            tr.target_line
        ));
    }
    for u in node.effects.surfaced_unresolved() {
        rows.push(format!(
            "  unknown {}:{} {} ({})",
            node.file, u.line, u.expr, u.reason
        ));
    }
    let low = node.effects.low_unresolved_count();
    if low > 0 {
        rows.push(format!(
            "  folded-low-signal: {low} unresolved calls (--format json for full list)"
        ));
    }
    for edge in &node.callers {
        if let Some(c) = graph.nodes.get(edge.target) {
            rows.push(format!(
                "  <- {}:{} {} [{}]",
                c.file,
                edge.line,
                c.qualified_name,
                c.effects.short_tag()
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
                c.effects.short_tag()
            ));
        }
    }
    for &t_idx in &node.referenced_types {
        if let Some(td) = graph.types.get(t_idx) {
            rows.push(format!(
                "  type {}:{} {} {}",
                td.file, td.line, td.kind, td.name
            ));
        }
    }
    for test in &node.covering_tests {
        rows.push(format!(
            "  test {}:{} {} [{}]",
            test.file,
            test.line,
            test.name,
            test.link.label()
        ));
    }
    for ob in &node.open_obligations {
        rows.push(format!("  open {ob}"));
    }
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
        accepted.push(format!(
            "... (+{omitted} rows; pass --full or larger --budget)"
        ));
    }
    accepted.join("\n")
}

fn render_overview_json(graph: &ProjectGraph, leaks: &[super::TransitiveLeak]) -> String {
    let s = graph.summary();
    object!(
        total => s.total.to_string(),
        no_detected_io => s.no_detected_io.to_string(),
        direct_effect => s.direct_effect.to_string(),
        transitive_effect => s.transitive_effect.to_string(),
        with_surfaced_unresolved => s.with_surfaced_unresolved.to_string(),
        with_any_unresolved => s.with_any_unresolved.to_string(),
        surfaced_unresolved_pct => pct_tenths(s.with_surfaced_unresolved, s.total),
        any_unresolved_pct => pct_tenths(s.with_any_unresolved, s.total),
        sealed => s.sealed.to_string(),
        leaks => array(leaks, |l| object!(
            file => quote(&l.file),
            line => l.line.to_string(),
            caller => quote(&l.caller),
            callee => quote(&l.callee),
            effect => quote(&l.effect),
            chain => array(&l.chain, |c| quote(c))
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
    let high_count = n
        .effects
        .unresolved
        .iter()
        .filter(|u| u.tier == UnresolvedTier::High)
        .count();
    let low_count = n.effects.unresolved.len().saturating_sub(high_count);
    object!(
        file => quote(&n.file),
        line => n.line.to_string(),
        name => quote(&n.name),
        qualified_name => quote(&n.qualified_name),
        signature => quote(&n.signature),
        pure_path => n.is_pure_path.to_string(),
        policy_status => quote(n.policy_status.label()),
        sealed => n.is_sealed.to_string(),
        effect => quote(&n.effects.short_tag()),
        direct_effects => array(&n.effects.direct, |(line, eff)| object!(
            line => line.to_string(),
            effect => quote(eff)
        )),
        transitive_effects => array(&n.effects.transitive, |tr| object!(
            effect => quote(&tr.effect),
            via => array(&tr.via, |v| quote(v)),
            target_file => quote(&tr.target_file),
            target_line => tr.target_line.to_string()
        )),
        unresolved_calls => array(&n.effects.unresolved, |u| object!(
            line => u.line.to_string(),
            expr => quote(&u.expr),
            reason => quote(&u.reason),
            tier => quote(u.tier.label())
        )),
        surfaced_unresolved_count => high_count.to_string(),
        folded_low_signal_count => low_count.to_string(),
        callers => array(&callers, |(c, line)| object!(
            file => quote(&c.file),
            line => line.to_string(),
            name => quote(&c.qualified_name)
        )),
        callees => array(&callees, |(c, line)| object!(
            file => quote(&c.file),
            line => line.to_string(),
            name => quote(&c.qualified_name),
            effect => quote(&c.effects.short_tag())
        )),
        tests => array(&n.covering_tests, |t| object!(
            file => quote(&t.file),
            line => t.line.to_string(),
            name => quote(&t.name),
            link => quote(t.link.label())
        ))
    )
}
