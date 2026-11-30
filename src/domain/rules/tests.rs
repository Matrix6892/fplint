use super::*;

fn options() -> Options {
    Options {
        pure_names: vec!["domain".to_string()],
        chain_limit: 4,
        ..Options::default()
    }
}

fn rules(path: &str, src: &str) -> Vec<(usize, String)> {
    check(path, src, &options())
        .into_iter()
        .map(|f| (f.line, f.rule))
        .collect()
}

#[test]
fn struct_with_lifetime_is_flagged_and_owned_is_not() {
    let src = "struct View<'a> { text: &'a str }\nstruct Owned<T> { text: T }\nfn f<'a>(x: &'a str) {}";
    assert_eq!(
        rules("src/a.rs", src),
        vec![(1, "struct-lifetime".to_string())]
    );
}

#[test]
fn allow_with_reason_suppresses_and_without_reason_is_reported() {
    let ok = "// fplint: allow(struct-lifetime): разбор без копирования, измерено\nstruct View<'a> { text: &'a str }";
    assert_eq!(rules("src/a.rs", ok), vec![]);
    let bad = "// fplint: allow(struct-lifetime)\nstruct View<'a> { text: &'a str }";
    assert_eq!(
        rules("src/a.rs", bad),
        vec![(1, "allow".to_string()), (2, "struct-lifetime".to_string())]
    );
}

#[test]
fn five_adapters_are_a_long_chain_and_four_are_not() {
    let four =
        "fn f(v: Vec<u8>) -> Vec<u8> { v.iter().map(a).filter(b).map(c).take(3).collect() }";
    assert_eq!(rules("src/a.rs", four), vec![]);
    let five = "fn f(v: Vec<u8>) -> Vec<u8> {\n v.iter().map(a).filter(b).map(c).take(3)\n .rev().collect::<Vec<u8>>() }";
    assert_eq!(rules("src/a.rs", five), vec![(3, "long-chain".to_string())]);
}

#[test]
fn monadic_option_result_chains_are_not_iterator_long_chains() {
    let monadic = "fn f(x: Option<u8>) -> Result<u8, ()> {\n x.and_then(a).or_else(b).ok_or_else(c).and_then(d).map_err(e).or_else(g)\n}";
    assert_eq!(rules("src/a.rs", monadic), vec![]);
}

#[test]
fn separate_statements_and_nested_closures_do_not_add_up() {
    let src = "fn f() {\n let a = x.iter().map(p).filter(q).collect();\n let b = y.iter().map(|i| i.iter().map(r).filter(s).count()).filter(t).collect();\n}";
    assert_eq!(rules("src/a.rs", src), vec![]);
}

#[test]
fn builder_calls_are_not_adapters() {
    let src =
        "fn f() { Command::new(x).arg(a).arg(b).arg(c).arg(d).arg(e).env(k, v).spawn(); }";
    assert_eq!(rules("src/a.rs", src), vec![]);
}

#[test]
fn derive_deserialize_next_to_try_from_bypasses_the_check() {
    let bad = "#[derive(Debug, Deserialize)]\npub struct Email(String);\nimpl TryFrom<String> for Email { type Error = E; }";
    assert_eq!(
        rules("src/a.rs", bad),
        vec![(2, "serde-bypass".to_string())]
    );
    let good = "#[derive(Deserialize)]\n#[serde(try_from = \"String\")]\npub struct Email(String);\nimpl TryFrom<String> for Email {}";
    assert_eq!(rules("src/a.rs", good), vec![]);
    let plain = "#[derive(Deserialize)]\npub struct Dto { a: u8 }";
    assert_eq!(rules("src/a.rs", plain), vec![]);
}

#[test]
fn infallible_try_from_is_exempt_and_cross_file_targets_are_enforced() {
    let infallible = "#[derive(Deserialize)]\npub struct WireDto { pub x: u8 }\nimpl TryFrom<Domain> for WireDto { type Error = std::convert::Infallible; }";
    assert_eq!(rules("src/a.rs", infallible), vec![]);

    let types_src = "#[derive(Deserialize)]\npub struct Port { pub value: u16 }";
    let convert_src = "impl TryFrom<u16> for Port { type Error = Err; }";
    let (conv_tokens, _) = production_code(lex_full(convert_src).tokens, Vec::new());
    let targets = validation::try_from_targets(&conv_tokens);
    let out = check_detailed_with_context("src/types.rs", types_src, &options(), &targets, &[]);
    let names: Vec<_> = out.findings.iter().map(|f| f.rule.as_str()).collect();
    assert!(names.contains(&"serde-bypass"), "{names:?}");
    assert!(names.contains(&"public-validated-field"), "{names:?}");
}

#[test]
fn field_attribute_does_not_leak_to_the_next_struct() {
    let src = "struct A {\n #[serde(try_from = \"X\")]\n f: F,\n}\n#[derive(Deserialize)]\nstruct B(String);\nimpl TryFrom<String> for B {}";
    assert_eq!(
        rules("src/a.rs", src),
        vec![(6, "serde-bypass".to_string())]
    );
}

#[test]
fn io_is_flagged_only_in_pure_paths() {
    let src = "use std::{collections::HashMap, fs, env};\nfn f() { let t = SystemTime::now(); println!(\"x\"); tokio::spawn(g); }";
    let expected = [(1, "pure-io".to_string()), (2, "pure-io".to_string())];
    let lines: Vec<(usize, String)> = rules("src/domain/price.rs", src);
    assert_eq!(lines.iter().filter(|hit| hit.0 == 1).count(), 2);
    assert_eq!(lines.iter().filter(|hit| hit.0 == 2).count(), 3);
    assert!(expected.iter().all(|hit| lines.contains(hit)));
    assert_eq!(rules("src/shell/io.rs", src), vec![]);
    assert_eq!(
        rules("src/domain.rs", "fn f() { std::fs::read(p); }"),
        vec![(1, "pure-io".to_string())]
    );
}

#[test]
fn aliased_clock_and_expanded_io_crates_are_caught_in_pure_paths() {
    let aliased_clock = "use std::time::SystemTime as Clock;\nfn f() { let _ = Clock::now(); }";
    assert_eq!(
        rules("src/domain/a.rs", aliased_clock),
        vec![(2, "pure-io".to_string())]
    );
    let aliased_fs = "use std::fs as disk;\nfn f() { let _ = disk::read(\"x\"); }";
    let hits = rules("src/domain/a.rs", aliased_fs);
    assert!(hits.contains(&(1, "pure-io".to_string())), "{hits:?}");
    assert!(hits.contains(&(2, "pure-io".to_string())), "{hits:?}");

    let expanded = "fn f() { let _ = quinn::Endpoint::client(a); let _ = fastrand::u64(..); }";
    assert_eq!(rules("src/domain/net.rs", expanded).len(), 2);
}

#[test]
fn match_fat_arrow_does_not_corrupt_angle_bracket_matching() {
    let src = "fn f(x: Option<u8>) { match x { Some(v) if v < 10 => { let _ = v; } _ => {} } }\n#[derive(Deserialize)]\npub struct S<T>(pub T);\nimpl TryFrom<u8> for S<u8> { type Error = (); }";
    let found = rules("src/a.rs", src);
    assert!(
        found.iter().any(|(_, r)| r == "serde-bypass"),
        "expected serde-bypass after match arm with `<` and `=>`: {found:?}"
    );
}

#[test]
fn pure_code_may_name_time_types_and_use_other_std_modules() {
    let src = "use std::time::{Duration, SystemTime};\nuse std::collections::BTreeMap;\nfn f(now: SystemTime, s: &str) -> usize { s.rand::<u8>(); format!(\"{now:?}\").len() }";
    assert_eq!(rules("src/domain/a.rs", src), vec![]);
}

#[test]
fn test_code_is_skipped() {
    let src = "fn f() {}\n#[cfg(test)]\nmod tests {\n struct V<'a>(&'a str);\n #[test]\n fn t() { std::fs::read(p); }\n}\n#[test]\nfn top() { println!(\"x\"); }\nstruct W<'a>(&'a str);";
    assert_eq!(
        rules("src/domain/a.rs", src),
        vec![(10, "struct-lifetime".to_string())]
    );
}

#[test]
fn array_semicolon_does_not_end_a_test_item() {
    assert_eq!(
        rules(
            "domain.rs",
            "#[cfg(test)] fn t(_: [u8;4]) { dbg!(0); }\nfn real(){dbg!(0);}"
        )
        .len(),
        1
    );
}

#[test]
fn test_framework_and_conjunctive_attributes_exclude_only_the_item() {
    for attr in [
        "cfg(all(unix,test))",
        "cfg(all(all(test),unix))",
        "test",
        "tokio::test",
        "async_std::test",
        "actix_rt::test",
        "rstest",
    ] {
        let src = format!("#[{attr}] async fn helper() {{dbg!(0);}}\nfn real(){{ dbg!(1); }}");
        assert_eq!(rules("domain.rs", &src), [(2, "pure-io".into())], "{attr}");
    }
    for attr in [
        "cfg(not(test))",
        "cfg(any(test, unix))",
        "cfg(all(unix,not(test)))",
    ] {
        assert_eq!(
            rules("domain.rs", &format!("#[{attr}] fn f(){{dbg!(1);}}")).len(),
            1
        );
    }
}

#[test]
fn inner_cfg_test_covers_the_containing_scope() {
    assert!(rules(
        "domain.rs",
        "//! test crate\n#![cfg(test)]\nfn f(){dbg!(1);}"
    )
    .is_empty());
    assert_eq!(
        rules(
            "domain.rs",
            "mod a {#![cfg(test)] fn f(){dbg!(0);}}\nfn real(){dbg!(0);}"
        ),
        [(2, "pure-io".into())]
    );
}

#[test]
fn strings_cannot_grant_exceptions() {
    let src = "let s=\"fplint: allow(pure-io): test fixture\";\ndbg!(1);";
    assert_eq!(rules("domain.rs", src), [(2, "pure-io".into())]);
}

#[test]
fn malformed_and_placeholder_exceptions_are_diagnostics() {
    for tail in [
        "(pure-io",
        "(pure-io):",
        "(pure-io): ...",
        "(pure-io): todo",
    ] {
        let src = format!("// fplint: allow{tail}\ndbg!(1);");
        assert_eq!(
            rules("domain.rs", &src),
            [(1, "allow".into()), (2, "pure-io".into())]
        );
    }
}

#[test]
fn unused_allows_are_located_even_in_multiline_comments() {
    let src = "/*\n * fplint: allow(pure-io): delegated logging\n */";
    let out = check_detailed("domain.rs", src, &options());
    assert_eq!(out.unused_allows.len(), 1);
    assert_eq!(out.findings[0].line, 2);
    assert_eq!(out.findings[0].rule, "unused-allow");
}

#[test]
fn conditional_deserialize_on_enum_and_where_clause_target() {
    let src = "#[cfg_attr(feature=\"serde\",derive(serde::Deserialize))]\nenum Email{A}\nimpl TryFrom<Input> for Email where Input: Bound {}";
    assert_eq!(rules("src/a.rs", src), [(2, "serde-bypass".into())]);
}

#[test]
fn tuple_and_named_public_fields_bypass_validation() {
    for field in ["(pub String);", "{ pub value:u16 }"] {
        assert_eq!(
            rules(
                "src/a.rs",
                &format!("pub struct Port{field}\nimpl TryFrom<X> for Port {{}}")
            ),
            [(1, "public-validated-field".into())]
        );
    }
    assert!(rules(
        "src/a.rs",
        "struct Port(pub(crate) u16); impl TryFrom<X> for Port {}"
    )
    .is_empty());
}

#[test]
fn bounds_and_static_fields_are_outside_lifetime_parameter_contract() {
    for src in [
        "struct A<T:'static>(T);",
        "struct A(&'static str);",
        "struct A<T: Trait<X,Y>>(T);",
    ] {
        assert!(rules("src/a.rs", src).is_empty());
    }
    assert_eq!(
        rules("src/a.rs", "enum V<'a>{Text(&'a str)}"),
        [(1, "struct-lifetime".into())]
    );
}

#[test]
fn pure_paths_ignore_directories_above_cargo_source_root() {
    let names = Options::default().pure_names;
    for p in [
        "/home/user/core/my-app/src/main.rs",
        r"C:\core\app\src\main.rs",
        "../core/app/src/main.rs",
        "./src/core/../main.rs",
    ] {
        assert!(!is_pure_path(p, &names), "{p}");
    }
    for p in [
        "/core/app/src/domain/a.rs",
        "./src/domain.rs",
        "domain/a.rs",
    ] {
        assert!(is_pure_path(p, &names), "{p}");
    }
}

#[test]
fn std_effects_and_absolute_crates() {
    for expr in [
        "::reqwest::get(url)",
        "std::io::stdin()",
        "dbg!(x)",
        "std::thread::sleep(d)",
    ] {
        assert_eq!(rules("domain.rs", expr).len(), 1, "{expr}");
    }
}

#[test]
fn pure_value_types_in_direct_and_grouped_imports() {
    for ty in [
        "IpAddr",
        "Ipv4Addr",
        "Ipv6Addr",
        "SocketAddr",
        "SocketAddrV4",
        "SocketAddrV6",
    ] {
        assert!(rules("domain.rs", &format!("use std::net::{ty};")).is_empty());
    }
    assert!(rules(
        "domain.rs",
        "use std::{process::{ExitCode,ExitStatus},net::IpAddr};"
    )
    .is_empty());
    assert_eq!(
        rules("domain.rs", "use std::net::{IpAddr,TcpStream};").len(),
        1
    );
}

#[test]
fn exact_clock_names_only() {
    assert!(rules("domain.rs", "Local::nowhere()").is_empty());
    for method in ["now", "now_utc", "now_local", "today", "today_utc"] {
        assert_eq!(rules("domain.rs", &format!("Local::{method}()")).len(), 1);
    }
}

#[test]
fn stringify_payload_is_inert() {
    let src = "stringify!({dbg!(std::fs::read(p));todo!()});\ndbg!(1);";
    assert_eq!(rules("domain.rs", src), [(2, "pure-io".into())]);
    assert!(check_detailed("domain.rs", src, &options())
        .obligations
        .is_empty());
}

#[test]
fn parenthesized_receiver_continues_the_chain_without_counting_arguments() {
    let src = "((it.map(a).map(b))).map(c).map(d).map(e).map(f)";
    assert_eq!(rules("src/a.rs", src).len(), 1);
    assert!(rules("src/a.rs", "f(it.map(a).map(b)).map(c).map(d).map(e)").is_empty());
}

#[test]
fn unbounded_chain_limit_never_overflows() {
    let opts = Options {
        chain_limit: usize::MAX,
        ..Options::default()
    };
    assert!(check("src/a.rs", "it.map(f)", &opts).is_empty());
}

#[test]
fn obligations_track_nested_functions_and_skip_test_items() {
    let src = "fn outer(){\n fn inner(){todo!()}\n unimplemented!(\"implement\") }\n#[test] fn t(){todo!()}";
    let out = check_detailed("x.rs", src, &options());
    assert_eq!(extract_obligations("x.rs", src), out.obligations);
    let names: Vec<_> = out
        .obligations
        .iter()
        .map(|o| {
            (
                o.file.as_str(),
                o.line,
                o.enclosing_fn_name.as_deref(),
                o.kind.as_str(),
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            ("x.rs", 2, Some("inner"), "todo"),
            ("x.rs", 3, Some("outer"), "unimplemented")
        ]
    );
}

#[test]
fn legacy_check_reports_lex_errors_without_clippy() {
    assert_eq!(
        rules("x.rs", "let x=r#\"truncated"),
        [(1, "syntax-error".into())]
    );
}

#[test]
fn inherent_validators_emit_one_grouped_finding_per_struct_with_getter_hint() {
    let src = "\
pub struct Pose {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}
impl Pose {
    pub fn from_dto(raw: Raw) -> Result<Self, Err> { Ok(raw) }
}
";
    let findings = check("src/a.rs", src, &options());
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].line, 1);
    assert_eq!(findings[0].rule, "public-validated-field");
    assert!(findings[0].hint.contains("3 публичных полей"), "{}", findings[0].hint);
    assert!(findings[0].hint.contains("геттер"), "{}", findings[0].hint);
}

#[test]
fn shared_state_bans_locks_in_pure_and_scopes_to_owners_in_shell() {
    let pure_src = "use std::sync::Mutex;\npub fn f() { let _m = Mutex::new(1); }";
    assert_eq!(
        rules("src/domain/a.rs", pure_src),
        [(2, "shared-state".into())]
    );

    let shell_src = "\
use std::sync::{Arc, Mutex};
struct Hub {
    a: Mutex<u32>,
    b: Mutex<u32>,
}
impl Hub {
    fn new() -> Self {
        Self { a: Mutex::new(0), b: Mutex::new(1) }
    }
    fn share(_m: Arc<Mutex<u32>>) {}
}
";
    // Only 1 finding on `struct Hub` (not duplicated per field, Mutex::new, or fn parameter).
    assert_eq!(rules("src/server.rs", shell_src), [(2, "shared-state".into())]);

    let allowed = shell_src.replace(
        "struct Hub {",
        "// fplint: allow(shared-state): single lock guards Hub counters\nstruct Hub {",
    );
    assert!(rules("src/server.rs", &allowed).is_empty());

    // Standalone Mutex::new in a file without an owning struct still fires.
    let standalone = "use std::sync::Mutex;\nfn main() { let m = Mutex::new(1); drop(m); }";
    assert_eq!(rules("src/main.rs", standalone), [(2, "shared-state".into())]);
}

#[test]
fn silent_ok_discard_catches_let_underscore_ok_bypass() {
    let bad = "fn f(rx: Rx) {\n    let _ = rx.recv().ok();\n}";
    assert_eq!(rules("src/main.rs", bad), [(2, "silent-ok-discard".into())]);

    let good = "fn f(rx: Rx) {\n    if let Some(v) = rx.recv().ok() { use_it(v); }\n    let _ = 1;\n}";
    assert!(rules("src/main.rs", good).is_empty());
}

#[test]
fn cfg_test_child_files_excludes_out_of_line_test_modules() {
    let sources = vec![
        (
            "crates/api/src/server/mod.rs".into(),
            "mod routes;\n#[cfg(test)]\nmod tests;\n".into(),
        ),
        ("crates/api/src/server/routes.rs".into(), "pub fn ok() {}".into()),
        ("crates/api/src/server/tests.rs".into(), "struct Fake;".into()),
        (
            "crates/api/src/server/tests/helpers.rs".into(),
            "struct Helper;".into(),
        ),
        (
            "crates/workflow/src/lib.rs".into(),
            "#[cfg(all(unix, test))]\npub(crate) mod unit_helpers;\n".into(),
        ),
        ("crates/workflow/src/unit_helpers.rs".into(), "fn h() {}".into()),
        ("src/foo.rs".into(), "#[cfg(test)] mod fakes;\n".into()),
        ("src/foo/fakes.rs".into(), "struct F;".into()),
    ];
    let excluded = cfg_test_child_files(&sources);
    assert!(excluded.contains("crates/api/src/server/tests.rs"));
    assert!(excluded.contains("crates/api/src/server/tests/helpers.rs"));
    assert!(excluded.contains("crates/workflow/src/unit_helpers.rs"));
    assert!(excluded.contains("src/foo/fakes.rs"));
    assert!(!excluded.contains("crates/api/src/server/routes.rs"));
    assert!(!excluded.contains("crates/api/src/server/mod.rs"));
}
