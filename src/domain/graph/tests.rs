use super::*;
use crate::domain::{args::Format, config::Settings, json, seal::SealManifest};

fn default_pure() -> PureConfig {
    Settings::builtin().pure
}

#[test]
fn try_binding_uses_the_declared_ok_type_of_the_resolved_call() {
    let src = r#"
        trait Inspect { fn inspect(&self); }
        impl Inspect for String { fn inspect(&self) {} }
        impl Inspect for Result<Packet, ()> { fn inspect(&self) {} }
        struct Packet;
        impl Packet { fn inspect(&self) { let _ = std::env::var("FLAG"); } }
        struct Reader;
        impl Reader { fn load(&self) -> Result<Packet, ()> { Ok(Packet) } }
        fn known(r: &Reader) -> Result<(), ()> { let out = r.load()?; out.inspect(); Ok(()) }
        fn make() -> ::core::result::Result<Packet, ()> { Ok(Packet) }
        fn free() -> Result<(), ()> { let out = make()?; out.inspect(); Ok(()) }
        fn generic<Packet>(value: Packet) -> Result<Packet, ()> { Ok(value) }
        fn uncertain<T: Inspect>(value: T) -> Result<(), ()> { let out = generic(value)?; out.inspect(); Ok(()) }
        fn wrapped(r: &Reader) { let out = r.load(); out.inspect(); }
    "#;
    let shadow = r#"
        use crate::{Packet, Inspect};
        type Result<T, E> = core::result::Result<E, T>;
        fn make_shadow() -> Result<Packet, String> { Ok(String::new()) }
        fn shadowed() -> core::result::Result<(), Packet> { let out = make_shadow()?; out.inspect(); Ok(()) }
    "#;
    let graph = ProjectGraph::build(
        &[
            ("src/lib.rs".into(), src.into()),
            ("src/shadow.rs".into(), shadow.into()),
        ],
        &default_pure(),
        &SealManifest::default(),
    );
    for name in ["known", "free"] {
        let node = graph.find_symbol(name)[0];
        assert!(node.callees.iter().any(|e| graph.nodes[e.target]
            .qualified_name
            .ends_with("Packet::inspect")));
        assert!(node.effects.has_known_effect(), "{name}");
    }
    for name in ["uncertain", "wrapped", "shadowed"] {
        let node = graph.find_symbol(name)[0];
        assert!(node.effects.has_any_unresolved(), "{name}");
        assert!(!node.effects.has_known_effect(), "{name}");
    }
}

#[test]
fn a_long_cycle_preserves_reachable_effects() {
    let mut shell = String::new();
    for i in 0..12 {
        shell.push_str(&format!("pub fn step_{i}() {{ step_{}(); }}\n", i + 1));
    }
    shell.push_str("pub fn step_12() { let _ = std::env::var(\"FLAG\"); step_0(); }");
    let sources = vec![
        ("src/shell.rs".into(), shell),
        ("src/domain/mod.rs".into(), "pub fn start() { crate::shell::step_0() }".into()),
    ];
    let graph = ProjectGraph::build(&sources, &default_pure(), &SealManifest::default());
    let leaks = graph.transitive_pure_leaks();
    assert_eq!(leaks.len(), 1);
    assert_eq!(leaks[0].effect, "std::env");
    assert_eq!(leaks[0].chain.len(), 13);
}

#[test]
fn impl_parameter_shadowing_a_concrete_type_stays_unresolved() {
    let source = r#"
        trait Check { fn enabled(&self); }
        struct W;
        impl W { fn enabled(&self) { let _ = std::env::var("FLAG"); } }
        struct Writer<T>(T);
        impl<W: Check> Writer<W> {
            fn get_ref(&self) -> &W { &self.0 }
            fn generic(&self, w: &W) { Self::get_ref(self).enabled(); w.enabled(); }
        }
        impl Writer<W> {
            fn concrete(&self) -> &W { &self.0 }
            fn use_concrete(&self) { Self::concrete(self).enabled(); }
        }
    "#;
    let graph = ProjectGraph::build(
        &[("src/lib.rs".into(), source.into())],
        &default_pure(),
        &SealManifest::default(),
    );
    assert_eq!(graph.find_symbol("get_ref")[0].return_type, None);
    let generic = graph.find_symbol("generic")[0];
    assert!(!generic.effects.has_known_effect());
    assert_eq!(generic.effects.unresolved.len(), 2, "{:?}", generic.effects);
    assert!(graph.find_symbol("use_concrete")[0].callees.iter().any(|edge| {
        let target = &graph.nodes[edge.target];
        target.impl_target.as_deref() == Some("W") && target.name == "enabled"
    }));
    assert!(graph.find_symbol("use_concrete")[0].effects.has_known_effect());
}

#[test]
fn only_scalar_slice_access_and_nominal_factory_returns_resolve_receivers() {
    let sources = vec![(
        "src/lib.rs".into(),
        r#"
        pub struct Item;
        impl Item { fn check(&self) {} }
        trait Check { fn check(&self); }
        impl Check for &[Item] { fn check(&self) {} }
        struct Other;
        impl Check for Other { fn check(&self) {} }
        fn opaque() -> impl Check { Other }
        fn scalar(items: &[Item], i: usize) { items[i].check(); }
        fn predicate(items: &[Item], i: usize) {
            items.get(i + 1).is_some_and(|x| { x.check(); true });
        }
        fn range(items: &[Item]) {
            items.get(..).is_some_and(|x| { x.check(); true });
        }
        fn nested(items: &[Item], other: Option<Other>) {
            items.first().is_some_and(|x| other.is_some_and(|x| { x.check(); true }));
        }
        fn slice(items: &[Item]) { (&items[..]).check(); }
        fn hidden() { opaque().check(); }
    "#
        .into(),
    )];
    let graph = ProjectGraph::build(&sources, &default_pure(), &SealManifest::default());
    for name in ["scalar", "predicate"] {
        let node = graph.find_symbol(name)[0];
        assert!(
            node.callees.iter().any(|edge| {
                graph.nodes[edge.target]
                    .qualified_name
                    .ends_with("Item::check")
            }),
            "{name}: {:?}",
            node.callees
        );
    }
    for name in ["slice", "range", "nested", "hidden"] {
        let node = graph.find_symbol(name)[0];
        assert!(
            node.effects.has_any_unresolved(),
            "{name}: {:?}",
            node.callees
        );
        assert!(!node
            .callees
            .iter()
            .any(|edge| graph.nodes[edge.target].name == "check"));
    }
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
    assert!(
        price_node
            .effects
            .transitive
            .iter()
            .any(|t| t.effect == "std::fs"),
        "{:?}",
        price_node.effects
    );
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
    assert_eq!(score.policy_status, PolicyStatus::PathHeuristic);
    assert!(!score.effects.has_known_effect());
    assert!(!score.effects.has_surfaced_unresolved());
    assert_eq!(score.callees.len(), 1);
    assert_eq!(score.covering_tests.len(), 1);
    assert_eq!(score.covering_tests[0].name, "score_caps");
    assert_eq!(score.covering_tests[0].link, TestLink::NameMatch);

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
    assert!(
        send.effects
            .transitive
            .iter()
            .any(|t| t.effect == "std::net"),
        "{:?}",
        send.effects
    );
    let decoy = graph.find_symbol("decoy")[0];
    assert!(!decoy.effects.has_known_effect());
    assert!(decoy.callees.is_empty());
    assert!(
        decoy
            .effects
            .surfaced_unresolved()
            .iter()
            .any(|u| u.expr == "low_level()"),
        "{:?}",
        decoy.effects.unresolved
    );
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
