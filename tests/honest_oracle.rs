//! Acceptance tests for 0.8.0 PR 1:
//! 1. Honest `graph` & `context` on `Writer::flush` (`src/writer.rs:1084`, matching rust-csv 05612e87).
//! 2. `map` on `pure_dirs` (`[PURE-DIR heuristic]`) + orthogonal direct effect & callback observations.
//! 3. Fast mode `--no-clippy src/domain/mod.rs` catching cross-file `shell::setting()` leaks and
//!    separating `partial` completeness / `skipped` from blocking findings.

#[expect(
    dead_code,
    unused_macros,
    unused_imports,
    reason = "standalone integration test uses only the production JSON reader"
)]
#[path = "../src/domain/json.rs"]
mod json;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("fplint-honest-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn run_raw(&self, args: &[&str]) -> Output {
        Command::new(Path::new(env!("CARGO_BIN_EXE_fplint")))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }

    fn run(&self, args: &[&str], expected_code: i32) -> String {
        let out = self.run_raw(args);
        assert_eq!(
            out.status.code(),
            Some(expected_code),
            "args={args:?}\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn writer_flush_reports_unresolved_call_at_exact_line_and_never_pure() {
    let dir = Fixture::new("writer-flush");
    dir.write(
        "Cargo.toml",
        "[package]\nname = \"csv_stub\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    dir.write("src/lib.rs", "pub mod writer;\n");

    // Pad to match rust-csv 05612e87e6e92910d40d7214b70952b8434fef9b src/writer.rs:1084 verbatim.
    let mut writer_rs = String::from(
        "use std::io;\npub struct Writer<W: io::Write> { wtr: Option<W>, buf: Vec<u8> }\nimpl<W: io::Write> Writer<W> {\n",
    );
    for _ in 4..1082 {
        writer_rs.push('\n');
    }
    writer_rs.push_str(
        "    pub fn flush(&mut self) -> io::Result<()> {\n\
         \x20       self.flush_buf()?;\n\
         \x20       self.wtr.as_mut().unwrap().flush()?;\n\
         \x20       Ok(())\n\
         \x20   }\n\
         \x20   fn flush_buf(&mut self) -> io::Result<()> {\n\
         \x20       self.wtr.as_mut().unwrap().write_all(&self.buf)?;\n\
         \x20       self.buf.clear();\n\
         \x20       Ok(())\n\
         \x20   }\n\
         }\n",
    );
    dir.write("src/writer.rs", &writer_rs);

    let graph_compact = dir.run(&["graph", "src/writer.rs:1084"], 0);
    assert!(
        graph_compact.contains("src/writer.rs:1084")
            && graph_compact.contains("self.wtr.as_mut().unwrap().flush()?"),
        "{graph_compact}"
    );
    assert!(
        !graph_compact.contains("PURE") && !graph_compact.contains("effects: pure"),
        "{graph_compact}"
    );

    let graph_json_raw = dir.run(&["graph", "src/writer.rs:1084", "--format", "json"], 0);
    let nodes = json::parse(&graph_json_raw).unwrap();
    let flush = &nodes.items()[0];
    let unresolved = flush.get("unresolved_calls").unwrap().items();
    assert!(
        unresolved.iter().any(|u| {
            u.get("line").and_then(json::Json::number) == Some(1084)
                && u.get("expr").and_then(json::Json::text)
                    == Some("self.wtr.as_mut().unwrap().flush()?")
                && u.get("tier").and_then(json::Json::text) == Some("high")
        }),
        "{graph_json_raw}"
    );
    // Low-signal std/value calls (`as_mut`, `unwrap`) stay visible in JSON rather than vanishing.
    assert!(
        unresolved
            .iter()
            .any(|u| u.get("tier").and_then(json::Json::text) == Some("low")),
        "{graph_json_raw}"
    );

    let overview_json_raw = dir.run(&["graph", "--format", "json"], 0);
    let overview = json::parse(&overview_json_raw).unwrap();
    assert!(overview.get("with_surfaced_unresolved").is_some());
    assert!(overview.get("with_any_unresolved").is_some());
    assert!(overview.get("surfaced_unresolved_pct").is_some());
    assert!(overview.get("any_unresolved_pct").is_some());

    let ctx_compact = dir.run(&["context", "src/writer.rs:1084"], 0);
    assert!(
        ctx_compact.contains("src/writer.rs:1084")
            && ctx_compact.contains("self.wtr.as_mut().unwrap().flush()?"),
        "{ctx_compact}"
    );
    assert!(
        ctx_compact.contains("folded-low-signal: 2 unresolved calls"),
        "{ctx_compact}"
    );
    assert!(
        !ctx_compact.contains("PURE") && !ctx_compact.contains("effects: pure"),
        "{ctx_compact}"
    );

    let ctx_json_raw = dir.run(&["context", "src/writer.rs:1084", "--format", "json"], 0);
    let ctx_json = json::parse(&ctx_json_raw).unwrap();
    assert!(
        ctx_json
            .items()
            .iter()
            .any(|row| row.text() == Some("folded-low-signal: 2 unresolved calls")),
        "{ctx_json_raw}"
    );
}

#[test]
fn map_uses_pure_dir_heuristic_and_graph_preserves_both_direct_effect_and_callback() {
    let dir = Fixture::new("dual-observations");
    dir.write(
        "Cargo.toml",
        "[package]\nname = \"dual_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    dir.write("src/lib.rs", "pub mod domain;\n");
    dir.write(
        "src/domain/mod.rs",
        "pub fn evaluate(callback: impl Fn()) -> Option<String> {\n\
         \x20   let mode = std::env::var(\"APP_MODE\").ok();\n\
         \x20   callback();\n\
         \x20   mode\n\
         }\n",
    );

    let map_out = dir.run(&["map", "src/domain"], 0);
    assert!(
        map_out.contains("src/domain/mod.rs [PURE-DIR heuristic]"),
        "{map_out}"
    );
    assert!(
        !map_out.contains(" [PURE]\n") && !map_out.ends_with(" [PURE]"),
        "{map_out}"
    );

    let graph_compact = dir.run(&["graph", "evaluate"], 0);
    assert!(
        graph_compact.contains("policy: path-heuristic"),
        "{graph_compact}"
    );
    assert!(graph_compact.contains("std::env"), "{graph_compact}");
    assert!(graph_compact.contains("callback()"), "{graph_compact}");

    let graph_json_raw = dir.run(&["graph", "evaluate", "--format", "json"], 0);
    let nodes = json::parse(&graph_json_raw).unwrap();
    let node = &nodes.items()[0];
    assert_eq!(
        node.get("policy_status").and_then(json::Json::text),
        Some("path-heuristic")
    );
    assert!(
        node.get("direct_effects")
            .unwrap()
            .items()
            .iter()
            .any(|d| d.get("effect").and_then(json::Json::text) == Some("std::env")),
        "{graph_json_raw}"
    );
    assert!(
        node.get("unresolved_calls")
            .unwrap()
            .items()
            .iter()
            .any(|u| {
                u.get("expr").and_then(json::Json::text) == Some("callback()")
                    && u.get("tier").and_then(json::Json::text) == Some("high")
            }),
        "{graph_json_raw}"
    );

    let ctx_compact = dir.run(&["context", "src/domain/mod.rs:2"], 0);
    assert!(
        ctx_compact.contains("policy: path-heuristic"),
        "{ctx_compact}"
    );
    assert!(
        ctx_compact.contains("effects: direct(std::env)"),
        "{ctx_compact}"
    );
    assert!(ctx_compact.contains("callback()"), "{ctx_compact}");
}

#[test]
fn fast_single_file_check_catches_shell_leak_and_reports_partial_completeness() {
    let dir = Fixture::new("fast-partial");
    dir.write(
        "Cargo.toml",
        "[package]\nname = \"fast_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    dir.write("src/lib.rs", "pub mod domain;\npub mod shell;\n");
    dir.write(
        "src/shell.rs",
        "pub fn setting() -> Option<String> {\n    std::env::var(\"APP_SETTING\").ok()\n}\n",
    );
    dir.write(
        "src/domain/mod.rs",
        "use crate::shell;\npub fn decide() -> bool {\n    shell::setting().is_some()\n}\n",
    );

    // 1. With leak: exits 1, reports transitive chain to shell::setting, AND marks partial completeness.
    let leak_compact = dir.run(&["--no-clippy", "src/domain/mod.rs"], 1);
    assert!(
        leak_compact.contains("pure-transitive-effect"),
        "{leak_compact}"
    );
    assert!(leak_compact.contains("shell::setting"), "{leak_compact}");
    assert!(leak_compact.contains("std::env"), "{leak_compact}");
    assert!(
        leak_compact.contains("completeness=partial"),
        "{leak_compact}"
    );
    assert!(
        leak_compact.contains("skipped=clippy,typecheck"),
        "{leak_compact}"
    );

    let leak_json_raw = dir.run(&["--no-clippy", "--format", "json", "src/domain/mod.rs"], 1);
    let leak_json = json::parse(&leak_json_raw).unwrap();
    assert_eq!(
        leak_json.get("verdict").and_then(json::Json::text),
        Some("violations")
    );
    let leak_cov = leak_json.get("coverage").unwrap();
    assert_eq!(
        leak_cov.get("completeness").and_then(json::Json::text),
        Some("partial")
    );
    let leak_skipped: Vec<_> = leak_cov
        .get("skipped")
        .unwrap()
        .items()
        .iter()
        .filter_map(json::Json::text)
        .collect();
    assert_eq!(leak_skipped, vec!["clippy", "typecheck"]);

    // 2. After removing leak: exits 0, verdict is `partial` (not `clean`), skipped lists clippy + typecheck.
    dir.write(
        "src/domain/mod.rs",
        "pub fn decide(enabled: bool) -> bool {\n    enabled\n}\n",
    );
    let clean_compact = dir.run(&["--no-clippy", "src/domain/mod.rs"], 0);
    assert!(clean_compact.contains("fplint: partial"), "{clean_compact}");
    assert!(!clean_compact.contains("fplint: чисто"), "{clean_compact}");
    assert!(
        clean_compact.contains("skipped=clippy,typecheck"),
        "{clean_compact}"
    );

    let clean_json_raw = dir.run(&["--no-clippy", "--format", "json", "src/domain/mod.rs"], 0);
    let clean_json = json::parse(&clean_json_raw).unwrap();
    assert_eq!(
        clean_json.get("verdict").and_then(json::Json::text),
        Some("partial")
    );
    let clean_cov = clean_json.get("coverage").unwrap();
    assert_eq!(
        clean_cov.get("completeness").and_then(json::Json::text),
        Some("partial")
    );
    let clean_skipped: Vec<_> = clean_cov
        .get("skipped")
        .unwrap()
        .items()
        .iter()
        .filter_map(json::Json::text)
        .collect();
    assert_eq!(clean_skipped, vec!["clippy", "typecheck"]);
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn staged_check_uses_index_snapshot_ignoring_unstaged_shell_edits() {
    let dir = Fixture::new("staged-snapshot");
    dir.write(
        "Cargo.toml",
        "[package]\nname = \"staged_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    dir.write("src/lib.rs", "pub mod domain;\npub mod shell;\n");
    dir.write(
        "src/shell.rs",
        "pub fn setting() -> Option<String> {\n    std::env::var(\"APP_SETTING\").ok()\n}\n",
    );
    dir.write("src/domain/mod.rs", "pub fn decide() -> bool { false }\n");

    git(&dir.0, &["init"]);
    git(&dir.0, &["config", "user.name", "test"]);
    git(&dir.0, &["config", "user.email", "test@example.com"]);
    git(&dir.0, &["add", "."]);
    git(&dir.0, &["commit", "-m", "init"]);

    // Stage a pure-domain edit that introduces a transitive leak via indexed shell::setting().
    dir.write(
        "src/domain/mod.rs",
        "use crate::shell;\npub fn decide() -> bool {\n    shell::setting().is_some()\n}\n",
    );
    git(&dir.0, &["add", "src/domain/mod.rs"]);

    let before = dir.run(&["--no-clippy", "--staged"], 1);
    assert!(before.contains("pure-transitive-effect"), "{before}");

    // Modify ONLY the working tree of shell.rs; the git index is completely unchanged.
    dir.write(
        "src/shell.rs",
        "pub fn setting() -> Option<String> {\n    None\n}\n",
    );

    let after = dir.run(&["--no-clippy", "--staged"], 1);
    assert!(after.contains("pure-transitive-effect"), "{after}");

    let after_explicit = dir.run(&["--no-clippy", "--staged", "src/domain/mod.rs"], 1);
    assert!(
        after_explicit.contains("pure-transitive-effect"),
        "{after_explicit}"
    );
}

#[test]
fn adding_shell_file_to_explicit_args_preserves_transitive_leak() {
    let dir = Fixture::new("multi-file-monotonic");
    dir.write(
        "Cargo.toml",
        "[package]\nname = \"mono_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    dir.write("src/lib.rs", "pub mod domain;\npub mod shell;\n");
    dir.write(
        "src/shell.rs",
        "pub fn setting() -> Option<String> {\n    std::env::var(\"APP_SETTING\").ok()\n}\n",
    );
    dir.write(
        "src/domain/mod.rs",
        "use crate::shell;\npub fn decide() -> bool {\n    shell::setting().is_some()\n}\n",
    );

    let one_file = dir.run(&["--no-clippy", "src/domain/mod.rs"], 1);
    assert!(one_file.contains("pure-transitive-effect"), "{one_file}");

    // Adding an unrelated non-pure file (`src/lib.rs`) must never hide the leak through `src/shell.rs`.
    let two_files = dir.run(&["--no-clippy", "src/domain/mod.rs", "src/lib.rs"], 1);
    assert!(two_files.contains("pure-transitive-effect"), "{two_files}");
    assert!(two_files.contains("shell::setting"), "{two_files}");
}

#[test]
fn trait_method_call_stays_unresolved_and_does_not_link_unrelated_type() {
    let dir = Fixture::new("trait-method");
    dir.write(
        "Cargo.toml",
        "[package]\nname = \"trait_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    dir.write(
        "src/lib.rs",
        "pub mod domain;\npub mod shell;\npub trait Formula {\n    fn recalculate(&self) -> u32;\n}\n",
    );
    dir.write(
        "src/shell.rs",
        "pub struct FileService;\nimpl FileService {\n    pub fn recalculate(&self) -> u32 {\n        let _ = std::env::var(\"APP_MODE\");\n        1\n    }\n}\n",
    );
    dir.write(
        "src/domain/mod.rs",
        "use crate::Formula;\npub fn evaluate(formula: &impl Formula) -> u32 {\n    formula.recalculate()\n}\n",
    );

    // Must NOT block valid pure domain code due to unrelated FileService::recalculate.
    let check_out = dir.run(&["--no-clippy"], 0);
    assert!(!check_out.contains("pure-transitive-effect"), "{check_out}");

    let graph_json_raw = dir.run(&["graph", "evaluate", "--format", "json"], 0);
    let nodes = json::parse(&graph_json_raw).unwrap();
    let eval = &nodes.items()[0];
    assert!(
        eval.get("callees").unwrap().items().is_empty(),
        "{graph_json_raw}"
    );
    assert!(
        eval.get("transitive_effects").unwrap().items().is_empty(),
        "{graph_json_raw}"
    );
    assert!(
        eval.get("unresolved_calls")
            .unwrap()
            .items()
            .iter()
            .any(|u| {
                u.get("expr").and_then(json::Json::text) == Some("formula.recalculate()")
                    && u.get("tier").and_then(json::Json::text) == Some("high")
            }),
        "{graph_json_raw}"
    );
}

#[test]
fn transitive_effects_preserve_all_effects_with_exact_coordinates() {
    let dir = Fixture::new("multi-effect-coords");
    dir.write(
        "Cargo.toml",
        "[package]\nname = \"coords_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    dir.write("src/lib.rs", "pub mod domain;\npub mod shell;\n");
    dir.write(
        "src/shell.rs",
        "pub fn setting() -> Option<String> {\n\
         \x20   let _ = std::fs::read_to_string(\"cfg.toml\");\n\
         \x20   std::env::var(\"APP_MODE\").ok()\n\
         }\n",
    );
    dir.write(
        "src/domain/mod.rs",
        "use crate::shell;\npub fn decide() -> bool {\n    shell::setting().is_some()\n}\n",
    );

    let graph_json_raw = dir.run(&["graph", "decide", "--format", "json"], 0);
    let nodes = json::parse(&graph_json_raw).unwrap();
    let decide = &nodes.items()[0];
    let transitive = decide.get("transitive_effects").unwrap().items();
    assert_eq!(transitive.len(), 2, "{graph_json_raw}");
    assert!(
        transitive.iter().any(|t| {
            t.get("effect").and_then(json::Json::text) == Some("std::fs")
                && t.get("target_line").and_then(json::Json::number) == Some(2)
        }),
        "{graph_json_raw}"
    );
    assert!(
        transitive.iter().any(|t| {
            t.get("effect").and_then(json::Json::text) == Some("std::env")
                && t.get("target_line").and_then(json::Json::number) == Some(3)
        }),
        "{graph_json_raw}"
    );

    let ctx = dir.run(&["context", "src/domain/mod.rs:3"], 0);
    assert!(
        ctx.contains("std::fs via shell::setting at src/shell.rs:2"),
        "{ctx}"
    );
    assert!(
        ctx.contains("std::env via shell::setting at src/shell.rs:3"),
        "{ctx}"
    );
}

#[test]
fn factory_results_and_shadowed_bindings_use_the_actual_receiver() {
    let dir = Fixture::new("receiver");
    dir.write(
        "Cargo.toml",
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\n",
    );
    dir.write("src/lib.rs", "pub mod shell; pub mod domain;");
    dir.write(
        "src/domain/mod.rs",
        r#"
use crate::shell::{Factory, Value};
pub fn inline() -> bool { Factory::build().enabled() }
pub fn local() -> bool { let v = Factory::build(); v.enabled() }
pub fn shadow(v: Factory) -> bool { let v: Value = v.convert(); v.enabled() }
pub fn nested(v: Factory) -> bool {
    { let v = Value; let _ = v.enabled(); }
    v.enabled()
}
"#,
    );
    for (factory, value, expected) in [
        ("true", "std::env::var(\"FLAG\").is_ok()", 4),
        ("std::env::var(\"FLAG\").is_ok()", "true", 1),
    ] {
        dir.write(
            "src/shell.rs",
            &format!(
                "
pub struct Factory;
pub struct Value;
impl Factory {{
    pub fn build() -> Value {{ Value }}
    pub fn convert(self) -> Value {{ Value }}
    pub fn enabled(&self) -> bool {{ {factory} }}
}}
impl Value {{ pub fn enabled(&self) -> bool {{ {value} }} }}
"
            ),
        );
        let report = dir.run(&["--no-clippy", "--full", "src/domain/mod.rs"], 1);
        assert_eq!(
            report.matches(" P6 pure-transitive-effect:").count(),
            expected,
            "{report}"
        );
        let raw = dir.run(&["graph", "shadow", "--format", "json"], 0);
        let parsed = json::parse(&raw).unwrap();
        let names: Vec<_> = parsed.items()[0]
            .get("callees")
            .unwrap()
            .items()
            .iter()
            .filter_map(|c| c.get("name").and_then(json::Json::text))
            .collect();
        assert!(
            names.contains(&"shell::Factory::convert") && names.contains(&"shell::Value::enabled"),
            "{raw}"
        );
    }
}

#[test]
fn mixed_workspace_edits_preserve_package_local_edges_in_both_orders() {
    let dir = Fixture::new("workspace-subset");
    dir.write(
        "Cargo.toml",
        "[workspace]\nmembers=['alpha','beta']\nresolver='2'\n",
    );
    for (pkg, body) in [
        ("alpha", "true"),
        ("beta", "std::env::var(\"FLAG\").is_ok()"),
    ] {
        dir.write(
            &format!("{pkg}/Cargo.toml"),
            &format!("[package]\nname='{pkg}'\nversion='0.1.0'\nedition='2021'\n"),
        );
        dir.write(
            &format!("{pkg}/src/lib.rs"),
            "pub mod domain; pub mod settings;",
        );
        dir.write(
            &format!("{pkg}/src/settings.rs"),
            &format!("pub fn enabled() -> bool {{ {body} }}"),
        );
        dir.write(
            &format!("{pkg}/src/domain/mod.rs"),
            "pub fn decide() -> bool { false }",
        );
    }
    git(&dir.0, &["init"]);
    git(&dir.0, &["add", "."]);
    git(
        &dir.0,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "base",
        ],
    );
    let a = "alpha/src/domain/mod.rs";
    let b = "beta/src/domain/mod.rs";
    for path in [a, b] {
        dir.write(
            path,
            "pub fn decide() -> bool { crate::settings::enabled() }",
        );
    }
    git(&dir.0, &["add", a, b]);
    for paths in [vec![b], vec![a, b], vec![b, a], vec!["--staged", a, b]] {
        let mut args = vec!["--no-clippy"];
        args.extend(paths);
        let out = dir.run(&args, 1);
        assert!(
            out.contains("beta/src/domain/mod.rs:1 P6 pure-transitive-effect"),
            "{out}"
        );
        assert_eq!(
            out.matches(" P6 pure-transitive-effect:").count(),
            1,
            "{out}"
        );
    }
}

#[test]
fn graph_resolves_a_renamed_workspace_dependency_through_a_type_reexport() {
    let dir = Fixture::new("workspace-alias");
    dir.write(
        "Cargo.toml",
        "[workspace]\nmembers=['adapter','app']\nresolver='2'\n",
    );
    dir.write(
        "adapter/Cargo.toml",
        "[package]\nname='adapter'\nversion='0.1.0'\nedition='2021'\n[lib]\nname='adapter_lib'\n",
    );
    dir.write(
        "adapter/src/lib.rs",
        "pub mod imp; pub use imp::Factory as Builder;",
    );
    dir.write(
        "adapter/src/imp.rs",
        "pub struct Value; pub struct Factory;
        impl Factory { pub fn make() -> Value { Value } }
        impl Value { pub fn enabled(&self) -> bool { std::env::var(\"FLAG\").is_ok() } }",
    );
    dir.write("app/Cargo.toml", "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n[dependencies]\ndriver={package='adapter',path='../adapter'}\n");
    dir.write("app/src/lib.rs", "pub mod domain;");
    dir.write(
        "app/src/domain/mod.rs",
        "pub fn decide() -> bool { driver::Builder::make().enabled() }",
    );
    let out = dir.run(&["graph", "decide", "--format", "json"], 0);
    let parsed = json::parse(&out).unwrap();
    let node = &parsed.items()[0];
    let callees = node.get("callees").unwrap().items();
    assert!(
        callees
            .iter()
            .any(|c| c.get("name").and_then(json::Json::text) == Some("imp::Factory::make")),
        "{out}"
    );
    assert!(
        node.get("transitive_effects")
            .unwrap()
            .items()
            .iter()
            .any(|e| e.get("target_file").and_then(json::Json::text) == Some("adapter/src/imp.rs")),
        "{out}"
    );
}
