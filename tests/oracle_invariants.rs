#[path = "../src/domain/json.rs"]
mod json;

use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

static CASE: AtomicUsize = AtomicUsize::new(0);
struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "fplint-{}-{}",
            std::process::id(),
            CASE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn write(&self, file: &str, content: &str) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    fn package(&self, dir: &str, name: &str, extra: &str, src: &str) {
        self.write(
            &format!("{dir}/Cargo.toml"),
            &format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n{extra}\n"),
        );
        self.write(&format!("{dir}/src/lib.rs"), src);
    }
    fn run(&self, args: &[&str], code: i32) -> Output {
        let output = Command::new(env!("CARGO_BIN_EXE_fplint"))
            .args(args)
            .current_dir(&self.0)
            .env_remove("CARGO_TARGET_DIR")
            .env("CARGO_NET_OFFLINE", "true")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        output
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
#[test]
fn warning_before_build_script_failure() {
    let ws = Workspace::new();
    ws.package(".", "broken", "", "");
    ws.write(
        "build.rs",
        "fn main() { let unused = 1; eprintln!(\"oracle-build-cause\"); std::process::exit(17); }",
    );
    let out = ws.run(&[], 2);
    assert!(String::from_utf8(out.stdout)
        .unwrap()
        .contains("oracle-build-cause"));
}
#[test]
fn missing_explicit_path() {
    Workspace::new().run(&["--no-clippy", "missing.rs"], 2);
}
#[test]
fn package_selection() {
    let ws = Workspace::new();
    ws.write("fplint.toml", "profile='strict'");
    ws.write(
        "Cargo.toml",
        "[workspace]\nmembers=['api','worker']\nresolver='2'",
    );
    ws.package("api", "api", "", "");
    ws.package("worker", "worker", "", "pub struct Bad<'a>(pub &'a str);");
    ws.run(&["--", "-p", "api"], 0);
    ws.run(&["--", "-p", "worker"], 1);
    ws.run(&["--no-clippy", ".", "--", "-p", "worker"], 1);
}
#[test]
fn normal_dependency_even_when_renamed() {
    let ws = Workspace::new();
    ws.package(
        ".",
        "domain",
        "[dependencies]\nrandom={package='rand',path='stub'}",
        "",
    );
    ws.package("stub", "rand", "", "");
    let out = ws.run(&["--no-clippy"], 1);
    assert!(String::from_utf8(out.stdout).unwrap().contains("rand"));
}
#[test]
fn doctor_checks_active_configuration() {
    let ws = Workspace::new();
    ws.package(".", "app", "", "");
    ws.run(&["doctor"], 2);
    ws.write("clippy.toml", include_str!("../clippy.toml"));
    ws.run(&["doctor"], 0);
}
#[test]
fn json_report() {
    let ws = Workspace::new();
    ws.write("main.rs", "fn main() {}");
    let out = ws.run(&["--no-clippy", "--format", "json", "main.rs"], 0);
    let report = json::parse(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
    assert_eq!(
        report
            .get("coverage")
            .unwrap()
            .get("files_scanned")
            .unwrap()
            .number(),
        Some(1)
    );
    let encoded =
        json::object!(verdict=>json::escape_json_str("partial"), empty=>json::array(&[0],usize::to_string));
    assert_eq!(
        json::parse(&encoded).unwrap().get("verdict"),
        report.get("verdict")
    );
    assert_eq!(
        report
            .get("coverage")
            .unwrap()
            .get("completeness")
            .unwrap()
            .text(),
        Some("partial")
    );
}

#[test]
fn init_preserves_existing_files_until_forced() {
    let ws = Workspace::new();
    ws.package(".", "app", "", "");
    ws.write("clippy.toml", "# custom");
    ws.run(&["init"], 0);
    assert_eq!(fs::read_to_string(ws.0.join("clippy.toml")).unwrap(), "# custom");
    ws.run(&["doctor"], 2);
    ws.run(&["init", "--force"], 0);
    ws.run(&["doctor"], 0);
}

#[test]
fn manifest_selection_and_nonblocking_rules() {
    let ws = Workspace::new();
    ws.write("fplint.toml", "profile='strict'");
    ws.write(
        "Cargo.toml",
        "[workspace]\nmembers=['api','worker']\nresolver='2'",
    );
    ws.package("api", "api", "", "pub struct Borrow<'a>(pub &'a str);");
    ws.package("worker", "worker", "", "");
    ws.run(&["--no-clippy", "--", "--manifest-path", "worker/Cargo.toml"], 0);
    ws.run(&["--no-clippy", "--", "--manifest-path=api/Cargo.toml"], 1);
    ws.write("fplint.toml", "[rules]\nstruct-lifetime='advice'");
    let out = ws.run(&["--no-clippy", "--format", "json", "--", "-papi"], 0);
    let result = json::parse(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
    assert_eq!(
        result.get("findings").unwrap().items()[0]
            .get("severity")
            .unwrap()
            .text(),
        Some("advice")
    );
    assert_eq!(
        result
            .get("coverage")
            .unwrap()
            .get("rendered_bytes")
            .unwrap()
            .number(),
        Some(out.stdout.len())
    );
}

#[cfg(unix)]
#[test]
fn symlink_cycles_and_unreadable_directories() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let ws = Workspace::new();
    ws.write("src/lib.rs", "");
    symlink(&ws.0, ws.0.join("src/cycle")).unwrap();
    ws.run(&["--no-clippy"], 0);
    let dir = ws.0.join("src");
    let saved = fs::metadata(&dir).unwrap().permissions();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    // Root may bypass permissions in CI.
    let denied = fs::read_dir(&dir).is_err();
    let out = Command::new(env!("CARGO_BIN_EXE_fplint"))
        .arg("--no-clippy")
        .current_dir(&ws.0)
        .output();
    fs::set_permissions(&dir, saved).unwrap();
    if denied {
        assert_eq!(out.unwrap().status.code(), Some(2));
    }
}

#[test]
fn changed_includes_new_files_and_staged_uses_index() {
    let ws = Workspace::new();
    ws.write("fplint.toml", "profile='strict'");
    let git = |args: &[&str]| {
        assert!(Command::new("git")
            .args(args)
            .current_dir(&ws.0)
            .status()
            .unwrap()
            .success())
    };
    git(&["init", "-q"]);
    ws.write("lib.rs", "struct Borrow<'a>(&'a str);");
    ws.run(&["--no-clippy", "--changed"], 1);
    git(&["add", "lib.rs"]);
    ws.write("lib.rs", "");
    ws.run(&["--no-clippy", "--staged"], 1);
    ws.run(&["--no-clippy", "--changed"], 0);
}

#[test]
fn telemetry_and_budget_preserve_the_verdict() {
    let ws = Workspace::new();
    ws.write("fplint.toml", "profile='strict'");
    ws.write(
        "lib.rs",
        "struct First<'a>(&'a str);\nstruct Second<'b>(&'b str);",
    );
    let out = ws.run(
        &["--no-clippy", "--budget", "1", "--telemetry", "report.jsonl"],
        1,
    );
    assert!(String::from_utf8(out.stdout).unwrap().contains("+1 diagnostics"));
    let log = fs::read_to_string(ws.0.join("report.jsonl")).unwrap();
    let r = json::parse(&log).unwrap();
    assert_eq!(r.get("verdict").unwrap().text(), Some("violations"));
    assert_eq!(r.get("findings").unwrap().items().len(), 2);
    let out = ws.run(&["--no-clippy", "--full", "--budget", "1"], 1);
    assert!(!String::from_utf8(out.stdout).unwrap().contains("+1 diagnostics"));
}

#[test]
fn dev_and_build_dependencies_are_outside_the_pure_boundary() {
    let ws = Workspace::new();
    ws.package(
        ".",
        "core",
        "[dev-dependencies]\nrand={path='rand'}\n[build-dependencies]\ntokio={path='tokio'}",
        "",
    );
    ws.package("rand", "rand", "", "");
    ws.package("tokio", "tokio", "", "");
    ws.run(&["--no-clippy"], 0);
}

impl Workspace {
    fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=Oracle",
                "-c",
                "user.email=oracle@localhost",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(&self.0)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    fn commit(&self) {
        self.git(&["init", "-q"]);
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", "base"]);
    }
}

#[test]
fn verification_compares_snapshots_and_distinguishes_survivors() {
    let ws = Workspace::new();
    let base = "pub fn gate(x:i32)->bool { x > 0 }\n";
    ws.package(".", "gates", "", base);
    ws.commit();
    let candidate = base.replace(" > ", " >= ");
    ws.write("src/lib.rs", &candidate);
    let out = ws.run(
        &[
            "verify",
            "--mutate",
            "--base",
            "HEAD",
            "--telemetry",
            "events.jsonl",
        ],
        1,
    );
    assert!(String::from_utf8(out.stdout).unwrap().contains("SURVIVED"));
    ws.write(
        "tests/boundary.rs",
        "#[test] fn boundary(){assert!(gates::gate(0));}",
    );

    let out = ws.run(&["verify", "--base", "HEAD", "--telemetry", "events.jsonl"], 0);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("ConfirmedRegression") && text.contains("1 killed"),
        "{text}"
    );
    assert_eq!(fs::read_to_string(ws.0.join("src/lib.rs")).unwrap(), candidate);
    let log = fs::read_to_string(ws.0.join("events.jsonl")).unwrap();
    assert_eq!(
        json::parse(log.lines().last().unwrap())
            .unwrap()
            .get("seq")
            .unwrap()
            .number(),
        Some(2)
    );
}

#[test]
fn telemetry_reuses_report_identity_and_stats_reads_both_runs() {
    let ws = Workspace::new();
    ws.write("domain/lib.rs", "fn testable(){println!(\"hello\");}");
    let out = ws.run(
        &[
            "--no-clippy",
            "--telemetry",
            "events.jsonl",
            "--format",
            "json",
            "domain/lib.rs",
        ],
        1,
    );
    let r = json::parse(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
    let log = fs::read_to_string(ws.0.join("events.jsonl")).unwrap();
    let event = json::parse(&log).unwrap();
    assert_eq!(
        event.get("output_bytes").unwrap().number(),
        Some(out.stdout.len())
    );
    assert_eq!(
        event.get("findings").unwrap().items()[0].get("stable_id"),
        r.get("findings").unwrap().items()[0].get("stable_id")
    );
    ws.write("domain/lib.rs", "fn testable(){}");
    ws.run(
        &["--no-clippy", "--telemetry", "events.jsonl", "domain/lib.rs"],
        0,
    );
    let out = ws.run(&["stats", "events.jsonl"], 0);
    assert!(String::from_utf8(out.stdout).unwrap().contains("pure-io"));
}

#[test]
fn structural_audit_compares_index_and_worktree_separately() {
    let ws = Workspace::new();
    let base = include_str!("../eval/corpus/anticheat/expected_value/old.rs");
    ws.write("suite.rs", base);
    ws.commit();
    ws.write(
        "suite.rs",
        include_str!("../eval/corpus/anticheat/expected_value/new.rs"),
    );
    ws.git(&["add", "suite.rs"]);
    ws.write("suite.rs", base);
    let out = ws.run(&["--staged", "--no-clippy", "suite.rs"], 0);
    assert!(String::from_utf8(out.stdout)
        .unwrap()
        .contains("ChangedAssertion"));
    let out = ws.run(&["--no-clippy", "suite.rs"], 0);
    assert!(!String::from_utf8(out.stdout)
        .unwrap()
        .contains("ChangedAssertion"));
}

#[test]
fn real_compiler_packets_preserve_locations_and_expand() {
    let ws = Workspace::new();
    ws.package(
        ".",
        "packets",
        "",
        include_str!("../eval/corpus/cascades/borrow/src/lib.rs"),
    );
    let out = ws.run(&[], 1);
    let text = String::from_utf8(out.stdout).unwrap();
    for needle in ["E0502 src/lib.rs:5:", "origin src/lib.rs:4:", "use src/lib.rs:6:"] {
        assert!(text.contains(needle), "{text}");
    }
    ws.write(
        "src/lib.rs",
        include_str!("../eval/corpus/cascades/fallible_batch/src/lib.rs"),
    );
    let out = ws.run(&[], 1);
    assert!(String::from_utf8(out.stdout)
        .unwrap()
        .contains("+15 cascade errors hidden"));
    let full = ws.run(&["--full"], 1);
    assert_eq!(
        String::from_utf8(full.stdout)
            .unwrap()
            .matches("error[E0599]")
            .count(),
        16
    );
}
#[test]
fn long_chain_requires_strict_profile_or_an_explicit_rule() {
    let ws = Workspace::new();
    let src = "pub fn chain(v: &[u8]) -> Vec<u8> { v.iter().copied().map(|x| x).filter(|_| true).take(3).rev().collect() }";
    ws.package(".", "chain_demo", "", src);
    let fast = ["--no-clippy", "src/lib.rs", "--format", "json"];
    let has_chain = |out: Output| {
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("long-chain")
    };
    assert!(!has_chain(ws.run(&fast, 0)));
    ws.run(&["init"], 0);
    assert!(!fs::read_to_string(ws.0.join("fplint.toml"))
        .unwrap()
        .contains("eval/"));
    assert!(!has_chain(ws.run(&fast, 0)));
    assert!(has_chain(
        ws.run(&[fast.as_slice(), &["--profile", "strict"]].concat(), 1)
    ));
    for (level, code) in [("advice", 0), ("error", 1)] {
        ws.write("fplint.toml", &format!("[rules]\nlong-chain = '{level}'\n"));
        assert!(has_chain(ws.run(&fast, code)));
    }
}

#[test]
fn exclude_allows_explicit_files_and_advice_respects_profile() {
    let ws = Workspace::new();
    ws.write("fplint.toml", "exclude = ['fixtures']");
    ws.write("fixtures/bad.rs", "fn f(){\"");
    ws.write("src/view.rs", "struct View<'a>(&'a str);");
    ws.run(&["--no-clippy"], 0);
    ws.run(&["--no-clippy", "fixtures/bad.rs"], 1);
    ws.run(&["--no-clippy", "--profile", "strict", "src/view.rs"], 1);
}

#[test]
fn resolved_dependency_repairs_and_rendered_bytes_match_cargo() {
    let ws = Workspace::new();
    ws.package(
        ".",
        "caller",
        "[dependencies]\nprovider={path='provider'}",
        "pub fn call(){provider::decod(1);}",
    );
    ws.package("provider", "provider", "", "pub fn decode(x:u8)->u8{x}");
    let out = ws.run(&["--format", "json"], 1);
    let r = json::parse(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
    assert!(r
        .get("repair_packet")
        .unwrap()
        .text()
        .unwrap()
        .contains("pub fn decode(x:u8)->u8"));
    let raw = Command::new("cargo")
        .args(["clippy", "--message-format=json"])
        .current_dir(&ws.0)
        .output()
        .unwrap();
    let bytes: usize = String::from_utf8(raw.stdout)
        .unwrap()
        .lines()
        .filter_map(|l| {
            let e = json::parse(l).unwrap();
            Some(e.get("message")?.get("rendered")?.text()?.len())
        })
        .sum();
    assert_eq!(
        r.get("coverage")
            .unwrap()
            .get("raw_clippy_bytes")
            .unwrap()
            .number(),
        Some(bytes)
    );
    assert_eq!(
        r.get("coverage").unwrap().get("rendered_bytes").unwrap().number(),
        Some(out.stdout.len())
    );
}
#[test]
fn staged_verify_mutates_index_snapshot() {
    let ws = Workspace::new();
    ws.package(".", "threshold", "", "pub fn gate(x:i32)->bool{x>0}");
    ws.commit();
    ws.write("src/lib.rs", "pub fn gate(x:i32)->bool{x>=0}");
    ws.write("tests/b.rs", "#[test] fn b(){assert!(threshold::gate(0));}");
    ws.git(&["add", "src", "tests"]);
    ws.write("src/lib.rs", "broken worktree");
    let out = ws.run(&["verify", "--staged"], 0);
    assert!(String::from_utf8(out.stdout).unwrap().contains("1 killed"));
    assert_eq!(
        fs::read_to_string(ws.0.join("src/lib.rs")).unwrap(),
        "broken worktree"
    );
}

#[test]
fn implicit_package_check_uses_resolved_target_directories() {
    let ws = Workspace::new();
    ws.package(".", "targets", "[lib]\npath='engine/lib.rs'", "");
    ws.write("engine/lib.rs", "");
    ws.write("notes/domain/example.rs", "fn incomplete(){\"");
    ws.run(&["--no-clippy"], 0);
    ws.run(&["--no-clippy", "notes/domain/example.rs"], 1);
    ws.write("engine/domain/clock.rs", "fn now(){std::time::Instant::now();}");
    ws.run(&["--no-clippy"], 1);
}

#[test]
fn single_package_edit_loop_runs_without_external_tools() {
    let ws = Workspace::new();
    ws.package(".", "loop_fixture", "", "pub fn score() -> u8 { 3 }");
    for args in [
        &["--no-clippy", "--format", "json", "src"][..],
        &["obligations"], &["seal"], &["seal", "--check"],
        &["map", "src"], &["context", "src/lib.rs:1"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_fplint")).args(args)
            .current_dir(&ws.0).env("PATH", "/nonexistent").output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert!(!String::from_utf8(out.stdout).unwrap().contains(ws.0.to_str().unwrap()));
    }
}

#[test]
fn cached_metadata_detects_equal_length_changes_with_restored_timestamp() {
    let ws = Workspace::new();
    ws.package(".", "cache_a", "[lib]\npath='logic/lib.rs'", "");
    ws.write("logic/lib.rs", "");
    ws.write("Cargo.lock", "# a\n");
    let manifest = ws.0.join("Cargo.toml");
    let run = || Command::new(env!("CARGO_BIN_EXE_fplint"))
        .arg("obligations").current_dir(&ws.0).env("CARGO_TARGET_DIR", &ws.0)
        .env("PATH", "/nonexistent").output().unwrap().status.code();
    let warm = || {
        let out = Command::new(env!("CARGO_BIN_EXE_fplint"))
            .arg("obligations").current_dir(&ws.0).env("CARGO_TARGET_DIR", &ws.0)
            .output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(run(), Some(0));
    };
    for (path, from, to) in [(manifest, "cache_a", "cache_b"), (ws.0.join("Cargo.lock"), "# a", "# b")] {
        warm();
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        let content = fs::read_to_string(&path).unwrap();
        fs::write(&path, content.replace(from, to)).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert_eq!(run(), Some(2));
    }
}

#[test]
fn cached_metadata_invalidates_when_bin_subdir_gains_main_rs() {
    let ws = Workspace::new();
    ws.package(".", "bin_cache", "[lib]\npath='logic/lib.rs'", "");
    ws.write("logic/lib.rs", "");
    fs::create_dir_all(ws.0.join("src/bin/tool")).unwrap();
    let warm = Command::new(env!("CARGO_BIN_EXE_fplint"))
        .arg("obligations")
        .current_dir(&ws.0)
        .env("CARGO_TARGET_DIR", &ws.0)
        .output()
        .unwrap();
    assert!(warm.status.success(), "{warm:?}");
    ws.write("src/bin/tool/main.rs", "fn main() { todo!(); }");
    let after = Command::new(env!("CARGO_BIN_EXE_fplint"))
        .arg("obligations")
        .current_dir(&ws.0)
        .env("CARGO_TARGET_DIR", &ws.0)
        .output()
        .unwrap();
    assert_eq!(after.status.code(), Some(1));
    assert!(String::from_utf8(after.stdout).unwrap().contains("main"));
}

#[test]
fn implicit_no_clippy_still_reports_deleted_tracked_tests() {
    let ws = Workspace::new();
    ws.package(
        ".",
        "del_test",
        "",
        "pub fn ok() -> u8 { 1 }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn kept() { assert_eq!(super::ok(), 1); }\n}\n",
    );
    ws.git(&["init", "-q"]);
    ws.git(&["config", "user.name", "t"]);
    ws.git(&["config", "user.email", "t@e"]);
    ws.git(&["add", "."]);
    ws.git(&["commit", "-q", "-m", "base"]);
    ws.write("src/lib.rs", "pub fn ok() -> u8 { 1 }\n");
    let out = ws.run(&["--no-clippy", "--format", "json"], 0);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("DeletedTest"), "{text}");
}

#[test]
fn autoregressive_prunes_struct_lifetime_and_uses_granular_cast_lints() {
    let ws = Workspace::new();
    ws.package(
        ".",
        "casts",
        "",
        "pub struct View<'a>(pub &'a str);\npub fn widen(x: u16) -> u32 { x as u32 }\npub fn narrow(x: u64) -> u16 { x as u16 }\npub fn signed(x: i32) -> u32 { x as u32 }\n",
    );
    let out = ws.run(&["--format", "json"], 1);
    let report = json::parse(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
    let rules: Vec<&str> = report
        .get("findings")
        .unwrap()
        .items()
        .iter()
        .filter_map(|f| f.get("rule").and_then(json::Json::text))
        .collect();
    assert!(!rules.contains(&"struct-lifetime"), "{rules:?}");
    assert!(!rules.contains(&"as_conversions"), "{rules:?}");
    assert!(rules.contains(&"cast_possible_truncation"), "{rules:?}");
    assert!(rules.contains(&"cast_lossless"), "{rules:?}");
    assert!(rules.contains(&"cast_sign_loss"), "{rules:?}");

    let strict = ws.run(&["--profile", "strict", "--format", "json"], 1);
    let strict_report = json::parse(std::str::from_utf8(&strict.stdout).unwrap()).unwrap();
    let strict_rules: Vec<&str> = strict_report
        .get("findings")
        .unwrap()
        .items()
        .iter()
        .filter_map(|f| f.get("rule").and_then(json::Json::text))
        .collect();
    assert!(strict_rules.contains(&"struct-lifetime"), "{strict_rules:?}");
    assert!(strict_rules.contains(&"as_conversions"), "{strict_rules:?}");
}
