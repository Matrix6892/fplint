use super::*;
use crate::domain::{args::Format, config::Settings, json, seal::SealManifest};

fn default_pure() -> PureConfig {
    Settings::builtin().pure
}

#[test]
fn detects_multi_hop_transitive_effect_leak_into_pure_domain() {
    let sources = vec![
        (
            "src/shell/io.rs".into(),
            "use std::fs::read_to_string as load_disk;\npub fn read_cfg(p: &str) -> String { load_disk(p).unwrap_or_default() }\n".into(),
        ),
        (
            "src/helpers.rs".into(),
            "use crate::shell::io::read_cfg;\npub fn fetch_rate() -> u32 { let _ = read_cfg(\"r\"); 10 }\n".into(),
        ),
        (
            "src/domain/price.rs".into(),
            "use crate::helpers::fetch_rate;\npub fn total(x: u32) -> u32 { x + fetch_rate() }\n".into(),
        ),
    ];
    let graph = ProjectGraph::build(&sources, &default_pure(), &SealManifest::default());
    let leaks = graph.transitive_pure_leaks();
    assert_eq!(leaks.len(), 1, "{leaks:?}");
    assert_eq!(leaks[0].file, "src/domain/price.rs");
    assert_eq!(leaks[0].line, 2);
    assert_eq!(leaks[0].effect, "std::fs");
    assert_eq!(
        leaks[0].chain,
        vec!["helpers::fetch_rate", "shell::io::read_cfg"]
    );

    let price_node = graph.find_at("src/domain/price.rs", 2).unwrap();
    assert!(matches!(
        &price_node.effect_status,
        EffectStatus::Transitive { effect, .. } if effect == "std::fs"
    ));
}

#[test]
fn pure_helper_chain_has_zero_leaks_and_tracks_callers_callees() {
    let sources = vec![
        (
            "src/math.rs".into(),
            "pub fn clamp(x: u32) -> u32 { x.min(100) }\n".into(),
        ),
        (
            "src/domain/score.rs".into(),
            "use crate::math::clamp;\npub fn score(x: u32) -> u32 { clamp(x) }\n#[test]\nfn score_caps() { assert_eq!(score(200), 100); }\n".into(),
        ),
    ];
    let graph = ProjectGraph::build(&sources, &default_pure(), &SealManifest::default());
    assert!(graph.transitive_pure_leaks().is_empty());
    let score = graph.find_at("src/domain/score.rs", 2).unwrap();
    assert_eq!(score.effect_status, EffectStatus::Pure);
    assert_eq!(score.callees.len(), 1);
    assert_eq!(score.covering_tests.len(), 1);
    assert_eq!(score.covering_tests[0].name, "score_caps");

    let clamp = graph.find_at("src/math.rs", 1).unwrap();
    assert_eq!(clamp.callers.len(), 1);
    assert_eq!(graph.nodes[clamp.callers[0].target].name, "score");
}

#[test]
fn self_methods_and_local_shadowing_resolve_precisely() {
    let sources = vec![(
        "src/shell/net.rs".into(),
        "pub struct Client;\nimpl Client {\n    pub fn send(&self) { self.low_level(); }\n    fn low_level(&self) { let _ = std::net::TcpStream::connect(\"127.0.0.1:1\"); }\n}\npub fn decoy() { let low_level = || {}; low_level(); }\n".into(),
    )];
    let graph = ProjectGraph::build(&sources, &default_pure(), &SealManifest::default());
    let send = graph.find_symbol("send")[0];
    assert!(matches!(
        &send.effect_status,
        EffectStatus::Transitive { effect, .. } if effect == "std::net"
    ));
    let decoy = graph.find_symbol("decoy")[0];
    assert_eq!(decoy.effect_status, EffectStatus::Pure);
    assert!(decoy.callees.is_empty());
}

#[test]
fn graph_renders_valid_json_and_compact_within_budget() {
    let sources = vec![
        (
            "src/shell/clock.rs".into(),
            "pub fn now_ms() -> u64 { let _ = std::time::SystemTime::now(); 0 }\n".into(),
        ),
        (
            "src/domain/order.rs".into(),
            "use crate::shell::clock as clk;\npub struct OrderId(u64);\npub fn stamp() -> u64 { clk::now_ms() }\n".into(),
        ),
    ];
    let graph = ProjectGraph::build(&sources, &default_pure(), &SealManifest::default());
    let overview_json = render::render_overview(&graph, &Format::Json, 200, true);
    let parsed = json::parse(&overview_json).unwrap();
    assert_eq!(parsed.get("leaks").unwrap().items().len(), 1);

    let sym_compact = render::render_target(&graph, "stamp", &Format::Compact, 200, true).unwrap();
    assert!(sym_compact.contains("TRANSITIVE:std::time") || sym_compact.contains("SystemTime::now"), "{sym_compact}");
    assert!(sym_compact.contains("shell::clock::now_ms"), "{sym_compact}");

    let sym_json = render::render_target(&graph, "src/domain/order.rs:3", &Format::Json, 200, true).unwrap();
    assert_eq!(json::parse(&sym_json).unwrap().items().len(), 1);
}

#[test]
fn method_calls_do_not_collide_with_associated_fns_or_unrelated_crates() {
    let sources = vec![
        (
            "crates/adapters/src/skills.rs".into(),
            "pub struct SkillsFile;\nimpl SkillsFile {\n    pub fn create(p: &str) { let _ = std::fs::write(p, b\"\"); }\n    pub fn flush_remote_cache(&self) { let _ = std::fs::remove_file(\"x\"); }\n}\n".into(),
        ),
        (
            "crates/core/src/trace.rs".into(),
            "pub struct Local;\nimpl Local {\n    pub fn run(&self, b: Builder) {\n        let _ = b.create(true);\n        let _ = b.flush_remote_cache();\n    }\n}\n".into(),
        ),
        (
            "crates/core/src/uses_adapter.rs".into(),
            "use adapters::SkillsFile;\npub fn trigger(s: &SkillsFile) {\n    s.flush_remote_cache();\n}\n".into(),
        ),
    ];
    let graph = ProjectGraph::build(&sources, &default_pure(), &SealManifest::default());
    let leaks = graph.transitive_pure_leaks();
    assert_eq!(leaks.len(), 1, "{leaks:?}");
    assert_eq!(leaks[0].file, "crates/core/src/uses_adapter.rs");
    assert_eq!(leaks[0].callee, "skills::SkillsFile::flush_remote_cache");
}
