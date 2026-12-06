//! End-to-end acceptance tests for `fplint review` (0.8.0 PR 2):
//! - Scenario A: `> 10` -> `>= 10` on `review HEAD` (exact base SHA, callers, assertion proof vs weak test).
//! - Scenario B: Mixed `.rs` + `tests/` fixture + `README.md`, plus undeclared non-`tests/` fixture -> `inconclusive` (never fake regression) and `--test-input`.
//! - Scenario C: Committed PR range (`base..head`) and `--merge-base <target>` immune to dirty worktree.
//! - Scenario D: Refactor `unchanged-behavior` + `ChangedAssertion` advisory by default, blocking via `--block-test-edit` / `--require-regression`.
//! - Scenario E: `confirmed-regression (prod-panic)` in an unchanged downstream parser called by a changed caller.
//! - Scenario F: Invalid git ref exits `2` with valid JSON (`verdict: "review_error"`).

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

struct Repo(PathBuf);

impl Repo {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("fplint-review-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let repo = Self(dir);
        repo.git(&["init", "-b", "main"]);
        repo.git(&["config", "user.name", "fplint-test"]);
        repo.git(&["config", "user.email", "test@example.com"]);
        repo
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(&self.0)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn commit_all(&self, msg: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-m", msg]);
        self.git(&["rev-parse", "HEAD"]).trim().to_owned()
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

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const SAMPLE_PACKAGE: &str = "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n";

fn evidence<'a>(report: &'a json::Json, file: &str) -> &'a json::Json {
    report
        .get("counterfactual")
        .unwrap()
        .items()
        .iter()
        .find(|row| row.get("source_file").and_then(json::Json::text) == Some(file))
        .unwrap_or_else(|| panic!("missing evidence for {file}: {report:?}"))
}

#[test]
fn review_preserves_cargo_env_on_both_snapshots() {
    let repo = Repo::new("cargo-env");
    repo.write("Cargo.toml", SAMPLE_PACKAGE);
    repo.write(
        ".cargo/config.toml",
        "[env]\nFPLINT_ORACLE_TOKEN={value='configured',force=true}\n",
    );
    repo.write("src/lib.rs", "pub fn enabled() -> bool { std::env::var(\"FPLINT_ORACLE_TOKEN\").as_deref() == Ok(\"configured\") }\n");
    repo.commit_all("environment-dependent implementation");
    repo.write("src/lib.rs", "pub fn enabled() -> bool { true }\n");
    repo.write(
        "tests/env.rs",
        "#[test] fn enabled() { assert!(sample::enabled()); }\n",
    );
    let raw = repo.run(
        &["review", "HEAD", "--format", "json", "--require-regression"],
        1,
    );
    let report = json::parse(&raw).unwrap();
    assert_eq!(
        evidence(&report, "tests/env.rs")
            .get("status")
            .and_then(json::Json::text),
        Some("unchanged-behavior"),
        "{raw}"
    );
}

#[test]
fn review_binds_duplicate_names_to_their_workspace_targets() {
    let repo = Repo::new("workspace-targets");
    repo.write(
        "Cargo.toml",
        &format!(
            "{SAMPLE_PACKAGE}[workspace]\nmembers=['member']\ndefault-members=['.', 'member']\n"
        ),
    );
    repo.write(
        "member/Cargo.toml",
        &SAMPLE_PACKAGE.replace("'sample'", "'member'"),
    );
    repo.write("src/lib.rs", "pub fn enabled() -> bool { true }\n");
    repo.write("member/src/lib.rs", "pub fn enabled() -> bool { false }\n");
    repo.commit_all("member boundary fails");
    repo.write("member/src/lib.rs", "pub fn enabled() -> bool { true }\n");
    for (file, package) in [
        ("tests/api.rs", "sample"),
        ("member/tests/api.rs", "member"),
    ] {
        repo.write(
            file,
            &format!("#[test] fn boundary() {{ assert!({package}::enabled()); }}\n"),
        );
    }
    let args = ["review", "HEAD", "--format", "json", "--require-regression"];
    for (extra, exit, member_status) in [
        (vec![], 0, "confirmed-regression (assertion)"),
        (
            vec!["--", "-p", "sample", "--test", "api"],
            1,
            "inconclusive",
        ),
    ] {
        let raw = repo.run(&[args.as_slice(), &extra].concat(), exit);
        let report = json::parse(&raw).unwrap();
        assert_eq!(
            report.get("counterfactual").unwrap().items().len(),
            2,
            "{raw}"
        );
        for (file, status) in [
            ("tests/api.rs", "unchanged-behavior"),
            ("member/tests/api.rs", member_status),
        ] {
            let row = evidence(&report, file);
            assert_eq!(
                row.get("test").and_then(json::Json::text),
                Some("boundary"),
                "{raw}"
            );
            assert_eq!(
                row.get("status").and_then(json::Json::text),
                Some(status),
                "{raw}"
            );
        }
    }
}

#[test]
fn review_keeps_ignored_tests_advisory_unless_policy_blocks() {
    let repo = Repo::new("ignore");
    repo.write("Cargo.toml", SAMPLE_PACKAGE);
    repo.write("src/lib.rs", "pub fn enabled() -> bool { true }\n");
    let test = "#[test] fn delayed() { assert!(sample::enabled()); }\n";
    repo.write("tests/api.rs", test);
    repo.commit_all("active test");
    repo.write(
        "tests/api.rs",
        &format!("#[ignore = \"requires hardware\"]\n{test}"),
    );
    for (extra, expected) in [
        (vec![], 0),
        (vec!["--require-regression"], 1),
        (vec!["--block-test-edit", "ignored"], 1),
    ] {
        let raw = repo.run(
            &[&["review", "HEAD", "--format", "json"][..], &extra].concat(),
            expected,
        );
        let report = json::parse(&raw).unwrap();
        let row = evidence(&report, "tests/api.rs");
        assert_eq!(
            row.get("status").and_then(json::Json::text),
            Some("inconclusive"),
            "{raw}"
        );
        assert!(
            row.get("detail")
                .unwrap()
                .text()
                .unwrap()
                .contains("ignored"),
            "{raw}"
        );
    }
    repo.write(
        "tests/api.rs",
        "#[test] fn delayed() { assert!(!sample::enabled()); }\n",
    );
    let raw = repo.run(&["review", "HEAD", "--format", "json"], 1);
    assert!(raw.contains("candidate-failed"), "{raw}");
}

#[test]
fn review_requires_the_same_fixture_even_when_io_becomes_an_assertion() {
    let repo = Repo::new("fallback-fixture");
    repo.write(
        "Cargo.toml",
        "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n",
    );
    repo.write("src/lib.rs", "pub fn id(n: u8) -> u8 { n }\n");
    repo.commit_all("base");
    repo.write("data/sample.txt", "7");
    repo.write("tests/sample.rs", "#[test]\nfn reads_sample() { assert_eq!(std::fs::read_to_string(\"data/sample.txt\").unwrap_or_default(), \"7\"); }\n");
    let raw = repo.run(
        &["review", "HEAD", "--require-regression", "--format", "json"],
        1,
    );
    let report = json::parse(&raw).unwrap();
    let cf = &report.get("counterfactual").unwrap().items()[0];
    assert_eq!(
        cf.get("status").and_then(json::Json::text),
        Some("inconclusive")
    );
    assert!(cf
        .get("detail")
        .unwrap()
        .text()
        .unwrap()
        .contains("data/sample.txt"));
    let raw = repo.run(
        &[
            "review",
            "HEAD",
            "--test-input",
            "data/sample.txt",
            "--require-regression",
            "--format",
            "json",
        ],
        1,
    );
    assert!(raw.contains("unchanged-behavior"), "{raw}");
}

#[test]
fn review_grafts_a_changed_test_helper_without_copying_its_production_neighbor() {
    let repo = Repo::new("test-helper");
    repo.write(
        "Cargo.toml",
        "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n",
    );
    let base = "#[cfg(test)] mod checks;\n#[cfg(test)] fn fixture() -> u8 { 1 }\npub fn price() -> u8 { 3 }\n";
    repo.write("src/lib.rs", base);
    repo.write("src/checks.rs", "");
    repo.commit_all("base");
    repo.write("src/lib.rs", &base.replace("{ 1 }", "{ 2 }"));
    repo.write(
        "src/checks.rs",
        "#[test]\nfn helper_only() { assert_eq!(super::fixture(), 2); }\n",
    );
    let raw = repo.run(
        &["review", "HEAD", "--require-regression", "--format", "json"],
        1,
    );
    assert!(raw.contains("unchanged-behavior"), "{raw}");
    let report = json::parse(&raw).unwrap();
    assert!(report
        .get("overlaid_inputs")
        .unwrap()
        .items()
        .iter()
        .any(|entry| entry.get("path").and_then(json::Json::text) == Some("src/lib.rs")));
    repo.write(
        "src/lib.rs",
        &base.replace("{ 1 }", "{ 2 }").replace("{ 3 }", "{ 4 }"),
    );
    repo.write(
        "src/checks.rs",
        "#[test]\nfn price_with_fixture() { assert_eq!(super::price() + super::fixture(), 6); }\n",
    );
    let raw = repo.run(
        &["review", "HEAD", "--require-regression", "--format", "json"],
        0,
    );
    assert!(raw.contains("confirmed-regression (assertion)"), "{raw}");
}

#[test]
fn review_policy_comes_from_the_selected_snapshot() {
    let repo = Repo::new("snapshot-policy");
    repo.write(
        "src/lib.rs",
        "pub fn price() {}\n#[test]\nfn smoke() { assert!(true); }\n",
    );
    repo.write("fplint.toml", "review_block_test_edits = [\"deleted\"]\n");
    repo.commit_all("base");
    repo.write("src/lib.rs", "pub fn price() {}\n");
    let sha = repo.commit_all("delete smoke");
    repo.write("fplint.toml", "review_block_test_edits = []\n");
    let raw = repo.run(&["review", "HEAD~1..HEAD", "--format", "json"], 1);
    assert!(raw.contains(&format!("{sha}:fplint.toml")), "{raw}");
    let raw = repo.run(&["review", "--staged", "HEAD~1", "--format", "json"], 1);
    assert!(raw.contains("INDEX:fplint.toml"), "{raw}");
    repo.run(&["review", "HEAD~1", "--format", "json"], 0);
}

#[test]
fn review_reports_pure_deletions_on_both_sides_of_the_diff() {
    let repo = Repo::new("deleted-symbols");
    repo.write(
        "src/lib.rs",
        "pub fn price(mut n: u8) -> u8 {\n    n += 1;\n    n\n}\npub fn gone() {}\n",
    );
    repo.commit_all("base");
    repo.write("src/lib.rs", "pub fn price(mut n: u8) -> u8 {\n    n\n}\n");
    let raw = repo.run(&["review", "HEAD", "--format", "json"], 0);
    let report = json::parse(&raw).unwrap();
    let symbols = report.get("changed_symbols").unwrap().items();
    assert_eq!(symbols.len(), 2, "{raw}");
    let find = |name| {
        symbols
            .iter()
            .find(|s| s.get("qualified_name").unwrap().text() == Some(name))
            .unwrap()
    };
    assert_eq!(
        find("price").get("change_kind").unwrap().text(),
        Some("modified")
    );
    assert_eq!(
        find("gone").get("change_kind").unwrap().text(),
        Some("deleted")
    );
    assert!(find("gone")
        .get("signature")
        .unwrap()
        .text()
        .unwrap()
        .contains("fn gone()"));
}

#[test]
fn review_head_proves_boundary_regression_and_distinguishes_weak_test() {
    let repo = Repo::new("boundary");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"discount\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    repo.write(
        "src/lib.rs",
        "pub fn is_eligible(qty: u32) -> bool {\n    qty > 10\n}\n\n\
         pub fn apply_discount(qty: u32) -> u32 {\n    if is_eligible(qty) { qty - 1 } else { qty }\n}\n",
    );
    let base_sha = repo.commit_all("initial buggy boundary");

    // Patch A: fix > 10 -> >= 10, but add a weak test (qty=12) that passes on both versions.
    repo.write(
        "src/lib.rs",
        "pub fn is_eligible(qty: u32) -> bool {\n    qty >= 10\n}\n\n\
         pub fn apply_discount(qty: u32) -> u32 {\n    if is_eligible(qty) { qty - 1 } else { qty }\n}\n",
    );
    repo.write(
        "tests/boundary.rs",
        "#[test]\nfn accepts_12() {\n    assert!(discount::is_eligible(12));\n}\n",
    );

    let weak_json_raw = repo.run(&["review", "HEAD", "--format", "json"], 0);
    let weak = json::parse(&weak_json_raw).unwrap();
    assert_eq!(
        weak.get("base_sha").and_then(json::Json::text),
        Some(base_sha.as_str())
    );
    assert_eq!(weak.get("verdict").and_then(json::Json::text), Some("pass"));
    assert!(
        weak.get("changed_symbols")
            .unwrap()
            .items()
            .iter()
            .any(|s| {
                s.get("qualified_name").and_then(json::Json::text) == Some("is_eligible")
                    && s.get("callers")
                        .unwrap()
                        .items()
                        .iter()
                        .any(|c| c.text().is_some_and(|t| t.contains("apply_discount")))
            }),
        "{weak_json_raw}"
    );
    let weak_cf = weak.get("counterfactual").unwrap().items();
    assert_eq!(weak_cf.len(), 1, "{weak_json_raw}");
    assert_eq!(
        weak_cf[0].get("status").and_then(json::Json::text),
        Some("unchanged-behavior")
    );

    // Under --require-regression, the weak test fails policy with exit 1.
    let blocked_raw = repo.run(
        &["review", "HEAD", "--require-regression", "--format", "json"],
        1,
    );
    let blocked = json::parse(&blocked_raw).unwrap();
    assert_eq!(
        blocked.get("verdict").and_then(json::Json::text),
        Some("policy_violation")
    );

    // Patch B: add real boundary test for qty == 10.
    repo.write(
        "tests/boundary.rs",
        "#[test]\nfn boundary_at_10() {\n    assert_eq!(discount::is_eligible(10), true);\n}\n",
    );

    let proven_compact = repo.run(&["review", "HEAD", "--require-regression"], 0);
    assert!(proven_compact.contains(&base_sha[..12]), "{proven_compact}");
    assert!(
        proven_compact.contains("confirmed-regression (assertion)"),
        "{proven_compact}"
    );
    assert!(
        proven_compact.contains("boundary_at_10"),
        "{proven_compact}"
    );
    assert!(
        proven_compact.contains("tests/boundary.rs:3"),
        "{proven_compact}"
    );
    assert!(proven_compact.contains("2/2"), "{proven_compact}");

    let proven_json_raw = repo.run(
        &["review", "HEAD", "--require-regression", "--format", "json"],
        0,
    );
    let proven = json::parse(&proven_json_raw).unwrap();
    assert_eq!(
        proven.get("verdict").and_then(json::Json::text),
        Some("pass")
    );
    let cf = &proven.get("counterfactual").unwrap().items()[0];
    assert_eq!(
        cf.get("status").and_then(json::Json::text),
        Some("confirmed-regression (assertion)")
    );
    assert_eq!(
        cf.get("link").and_then(json::Json::text),
        Some("patch-differential")
    );
    assert_eq!(cf.get("runs").and_then(json::Json::text), Some("2/2"));
    assert!(
        cf.get("location")
            .and_then(json::Json::text)
            .is_some_and(|l| l.starts_with("tests/boundary.rs:3")),
        "{proven_json_raw}"
    );
}

#[test]
fn review_handles_declared_fixtures_ignores_readme_and_marks_undeclared_input_inconclusive() {
    let repo = Repo::new("fixtures");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"parser_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    repo.write(
        "src/lib.rs",
        "pub fn count_nonempty(input: &str) -> usize {\n    input.lines().count()\n}\n",
    );
    repo.commit_all("base");

    // Subcase B1: Rust fix + fixture under tests/ + unrelated README.md.
    repo.write(
        "src/lib.rs",
        "pub fn count_nonempty(input: &str) -> usize {\n    input.lines().filter(|l| !l.trim().is_empty()).count()\n}\n",
    );
    repo.write("README.md", "# Updated docs alongside bugfix\n");
    repo.write("tests/fixtures/sample.txt", "alpha\n\nbeta\n");
    repo.write(
        "tests/fixture_test.rs",
        "#[test]\nfn skips_blank_lines_in_fixture() {\n    let raw = std::fs::read_to_string(\"tests/fixtures/sample.txt\").unwrap();\n    assert_eq!(parser_demo::count_nonempty(&raw), 2);\n}\n",
    );

    let b1_raw = repo.run(
        &["review", "HEAD", "--require-regression", "--format", "json"],
        0,
    );
    let b1 = json::parse(&b1_raw).unwrap();
    assert!(
        b1.get("ambiguous_non_rs_changes")
            .unwrap()
            .items()
            .is_empty(),
        "README.md must not be flagged ambiguous: {b1_raw}"
    );
    let overlays = b1.get("overlaid_inputs").unwrap().items();
    assert!(
        overlays
            .iter()
            .any(|o| o.get("path").and_then(json::Json::text) == Some("tests/fixtures/sample.txt")),
        "{b1_raw}"
    );
    assert_eq!(
        b1.get("counterfactual").unwrap().items()[0]
            .get("status")
            .and_then(json::Json::text),
        Some("confirmed-regression (assertion)"),
        "{b1_raw}"
    );

    // Subcase B2: Undeclared fixture outside tests/ -> base lacks it -> NotFound -> inconclusive (NEVER fake regression!).
    let _ = fs::remove_file(repo.0.join("tests/fixtures/sample.txt"));
    repo.write("data/sample.txt", "alpha\n\nbeta\n");
    repo.write(
        "tests/fixture_test.rs",
        "#[test]\nfn skips_blank_lines_in_fixture() {\n    let raw = std::fs::read_to_string(\"data/sample.txt\").unwrap();\n    assert_eq!(parser_demo::count_nonempty(&raw), 2);\n}\n",
    );

    let b2_raw = repo.run(&["review", "HEAD", "--format", "json"], 0);
    let b2 = json::parse(&b2_raw).unwrap();
    let b2_cf = &b2.get("counterfactual").unwrap().items()[0];
    assert_eq!(
        b2_cf.get("status").and_then(json::Json::text),
        Some("inconclusive"),
        "missing non-tests fixture must be inconclusive, never confirmed-regression: {b2_raw}"
    );
    assert!(
        b2.get("ambiguous_non_rs_changes")
            .unwrap()
            .items()
            .iter()
            .any(|p| p.text() == Some("data/sample.txt")),
        "{b2_raw}"
    );

    // Declaring --test-input data/sample.txt makes both base and candidate see the exact same input.
    let b2_declared_raw = repo.run(
        &[
            "review",
            "HEAD",
            "--test-input",
            "data/sample.txt",
            "--require-regression",
            "--format",
            "json",
        ],
        0,
    );
    let b2_declared = json::parse(&b2_declared_raw).unwrap();
    assert_eq!(
        b2_declared.get("counterfactual").unwrap().items()[0]
            .get("status")
            .and_then(json::Json::text),
        Some("confirmed-regression (assertion)"),
        "{b2_declared_raw}"
    );
}

#[test]
fn review_committed_pr_range_and_merge_base_ignore_dirty_worktree() {
    let repo = Repo::new("pr-range");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"pr_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    repo.write(
        "src/lib.rs",
        "pub fn at_least_ten(x: u32) -> bool { x > 10 }\n",
    );
    let main_sha = repo.commit_all("main base");

    repo.git(&["checkout", "-b", "fix"]);
    repo.write(
        "src/lib.rs",
        "pub fn at_least_ten(x: u32) -> bool { x >= 10 }\n",
    );
    repo.write(
        "tests/reg.rs",
        "#[test]\nfn exact_ten() { assert!(pr_demo::at_least_ten(10)); }\n",
    );
    let fix_sha = repo.commit_all("fix boundary");

    // Advance main with an unrelated commit so merge-base differs from main tip.
    repo.git(&["checkout", "main"]);
    repo.write("README.md", "unrelated main commit\n");
    repo.commit_all("unrelated main commit");
    repo.git(&["checkout", "fix"]);

    // Dirty the working tree to prove committed range modes ignore uncommitted edits.
    repo.write("src/lib.rs", "this does not even compile {{{");

    for args in [
        vec![
            "review",
            "main..fix",
            "--require-regression",
            "--format",
            "json",
        ],
        vec![
            "review",
            "--merge-base",
            "main",
            "--require-regression",
            "--format",
            "json",
        ],
    ] {
        let raw = repo.run(&args, 0);
        let parsed = json::parse(&raw).unwrap();
        assert_eq!(
            parsed.get("candidate").and_then(json::Json::text),
            Some("COMMIT")
        );
        assert_eq!(
            parsed.get("head_sha").and_then(json::Json::text),
            Some(fix_sha.as_str())
        );
        if args[1] == "--merge-base" {
            assert_eq!(
                parsed.get("base_sha").and_then(json::Json::text),
                Some(main_sha.as_str())
            );
        }
        assert_eq!(
            parsed.get("counterfactual").unwrap().items()[0]
                .get("status")
                .and_then(json::Json::text),
            Some("confirmed-regression (assertion)"),
            "{raw}"
        );
    }
}

#[test]
fn review_changed_assertion_is_advisory_by_default_and_blocks_under_policy() {
    let repo = Repo::new("policy");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"pol_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    repo.write("src/lib.rs", "pub fn double(x: u32) -> u32 { x + x }\n");
    repo.write(
        "tests/basic.rs",
        "#[test]\nfn doubles_two() { assert_eq!(pol_demo::double(2), 4); }\n",
    );
    repo.commit_all("base");

    // Pure refactor + edited assertion (e.g. testing 3 -> 6 instead of 2 -> 4).
    repo.write("src/lib.rs", "pub fn double(x: u32) -> u32 { x * 2 }\n");
    repo.write(
        "tests/basic.rs",
        "#[test]\nfn doubles_two() { assert_eq!(pol_demo::double(3), 6); }\n",
    );

    let advisory_raw = repo.run(&["review", "HEAD", "--format", "json"], 0);
    let advisory = json::parse(&advisory_raw).unwrap();
    assert_eq!(
        advisory.get("verdict").and_then(json::Json::text),
        Some("pass")
    );
    let edits = advisory.get("test_edits").unwrap().items();
    assert_eq!(edits.len(), 1, "{advisory_raw}");
    assert_eq!(
        edits[0].get("kind").and_then(json::Json::text),
        Some("changed-assertion")
    );
    assert_eq!(edits[0].get("blocking"), Some(&json::Json::Bool(false)));
    assert_eq!(
        advisory.get("counterfactual").unwrap().items()[0]
            .get("status")
            .and_then(json::Json::text),
        Some("unchanged-behavior")
    );

    let blocked_raw = repo.run(
        &[
            "review",
            "HEAD",
            "--block-test-edit",
            "changed-assertion",
            "--format",
            "json",
        ],
        1,
    );
    let blocked = json::parse(&blocked_raw).unwrap();
    assert_eq!(
        blocked.get("verdict").and_then(json::Json::text),
        Some("policy_violation")
    );
    assert_eq!(
        blocked.get("test_edits").unwrap().items()[0].get("blocking"),
        Some(&json::Json::Bool(true))
    );
}

#[test]
fn review_confirms_prod_panic_in_unchanged_downstream_parser() {
    let repo = Repo::new("prod-panic");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"panic_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    repo.write(
        "src/parser.rs",
        "pub fn first_byte(s: &str) -> u8 {\n    s.as_bytes()[0]\n}\n",
    );
    repo.write(
        "src/lib.rs",
        "mod parser;\npub fn safe_first(s: &str) -> Option<u8> {\n    Some(parser::first_byte(s))\n}\n",
    );
    repo.commit_all("base with panic on empty input");

    // Fix caller in src/lib.rs without touching src/parser.rs at all.
    repo.write(
        "src/lib.rs",
        "mod parser;\npub fn safe_first(s: &str) -> Option<u8> {\n    if s.is_empty() { None } else { Some(parser::first_byte(s)) }\n}\n",
    );
    repo.write(
        "tests/empty.rs",
        "#[test]\nfn handles_empty_input() {\n    assert_eq!(panic_demo::safe_first(\"\"), None);\n}\n",
    );

    let raw = repo.run(
        &["review", "HEAD", "--require-regression", "--format", "json"],
        0,
    );
    let parsed = json::parse(&raw).unwrap();
    let cf = &parsed.get("counterfactual").unwrap().items()[0];
    assert_eq!(
        cf.get("status").and_then(json::Json::text),
        Some("confirmed-regression (prod-panic)"),
        "{raw}"
    );
    assert!(
        cf.get("location")
            .and_then(json::Json::text)
            .is_some_and(|l| l.starts_with("src/parser.rs:2")),
        "{raw}"
    );
}

#[test]
fn review_invalid_ref_exits_2_and_emits_valid_json() {
    let repo = Repo::new("bad-ref");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"err_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    repo.write("src/lib.rs", "pub fn x() -> u8 { 1 }\n");
    repo.commit_all("init");

    let raw = repo.run(&["review", "no-such-ref-xyz", "--format", "json"], 2);
    let parsed = json::parse(&raw).unwrap();
    assert_eq!(
        parsed.get("verdict").and_then(json::Json::text),
        Some("review_error")
    );
    assert!(!parsed.get("errors").unwrap().items().is_empty(), "{raw}");
}

#[test]
fn review_grafts_inline_cfg_tests_and_staged_ignores_unstaged_edits() {
    let repo = Repo::new("inline-staged");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"inline_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    repo.write(
        "src/lib.rs",
        "pub fn eligible(x: u32) -> bool {\n    x > 10\n}\n",
    );
    repo.commit_all("base");

    // Stage both the production fix and an inline #[cfg(test)] regression test in src/lib.rs.
    repo.write(
        "src/lib.rs",
        "pub fn eligible(x: u32) -> bool {\n    x >= 10\n}\n\n\
         #[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn exact_ten() {\n        assert!(eligible(10));\n    }\n}\n",
    );
    repo.git(&["add", "src/lib.rs"]);

    // Break the working tree without staging; --staged must still see only the clean index!
    repo.write("src/lib.rs", "broken syntax {{{");

    let raw = repo.run(
        &[
            "review",
            "HEAD",
            "--staged",
            "--require-regression",
            "--format",
            "json",
        ],
        0,
    );
    let parsed = json::parse(&raw).unwrap();
    assert_eq!(
        parsed.get("candidate").and_then(json::Json::text),
        Some("INDEX")
    );
    assert!(
        parsed
            .get("overlaid_inputs")
            .unwrap()
            .items()
            .iter()
            .any(|o| {
                o.get("path").and_then(json::Json::text) == Some("src/lib.rs")
                    && o.get("kind").and_then(json::Json::text) == Some("grafted-inline-tests")
            }),
        "{raw}"
    );
    assert_eq!(
        parsed.get("counterfactual").unwrap().items()[0]
            .get("status")
            .and_then(json::Json::text),
        Some("confirmed-regression (assertion)"),
        "{raw}"
    );
}

#[test]
fn review_marks_nondeterministic_base_failure_as_flaky() {
    let repo = Repo::new("flaky-2of2");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"flaky_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    repo.write("src/lib.rs", "pub fn fixed() -> bool { false }\n");
    repo.commit_all("base");

    // Use a unique external marker file so base run 1 fails and base run 2 passes.
    let marker =
        std::env::temp_dir().join(format!("fplint-flaky-marker-{}.flag", std::process::id()));
    let _ = fs::remove_file(&marker);
    let marker_str = marker.to_string_lossy().replace('\\', "/");

    repo.write("src/lib.rs", "pub fn fixed() -> bool { true }\n");
    repo.write(
        "tests/flaky.rs",
        &format!(
            "#[test]\nfn alternates_on_base() {{\n    if flaky_demo::fixed() {{ return; }}\n    let p = std::path::Path::new(\"{marker_str}\");\n    if !p.exists() {{\n        std::fs::write(p, b\"1\").unwrap();\n        assert_eq!(1, 2);\n    }}\n}}\n"
        ),
    );

    let raw = repo.run(&["review", "HEAD", "--format", "json"], 0);
    let _ = fs::remove_file(&marker);
    let parsed = json::parse(&raw).unwrap();
    assert_eq!(
        parsed.get("counterfactual").unwrap().items()[0]
            .get("status")
            .and_then(json::Json::text),
        Some("flaky"),
        "{raw}"
    );

    // Under --require-regression, flaky must NOT count as a confirmed regression (exit 1).
    let _ = fs::remove_file(&marker);
    let req_raw = repo.run(
        &["review", "HEAD", "--require-regression", "--format", "json"],
        1,
    );
    let _ = fs::remove_file(&marker);
    let req = json::parse(&req_raw).unwrap();
    assert_eq!(
        req.get("verdict").and_then(json::Json::text),
        Some("policy_violation"),
        "{req_raw}"
    );
}

#[test]
fn review_isolates_base_compile_errors_per_target_and_batches_sibling_tests() {
    let repo = Repo::new("target-isolation");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"iso_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    repo.write("src/lib.rs", "pub fn eligible(x: u32) -> bool { x > 10 }\n");
    repo.commit_all("base");

    // Add a new helper + two unit tests (will fail to compile on base because `new_helper` didn't exist),
    // AND two integration tests against the existing public API (one proves the bug, one passes on both).
    repo.write(
        "src/lib.rs",
        "pub fn eligible(x: u32) -> bool { x >= 10 }\n\
         fn new_helper() -> u32 { 7 }\n\
         #[cfg(test)]\nmod tests {\n    use super::*;\n\
             #[test] fn unit_uses_new_api_a() { assert_eq!(new_helper(), 7); }\n\
             #[test] fn unit_uses_new_api_b() { assert!(new_helper() > 0); }\n\
         }\n",
    );
    repo.write(
        "tests/public_api.rs",
        "#[test] fn proves_boundary_10() { assert!(iso_demo::eligible(10)); }\n\
         #[test] fn weak_above_10() { assert!(iso_demo::eligible(20)); }\n",
    );

    let raw = repo.run(
        &["review", "HEAD", "--require-regression", "--format", "json"],
        0,
    );
    let parsed = json::parse(&raw).unwrap();
    let items = parsed.get("counterfactual").unwrap().items();
    assert_eq!(items.len(), 4, "{raw}");
    let find = |name: &str| {
        items
            .iter()
            .find(|c| c.get("test").and_then(json::Json::text) == Some(name))
            .unwrap_or_else(|| panic!("missing test {name} in {raw}"))
    };
    for unit in ["tests::unit_uses_new_api_a", "tests::unit_uses_new_api_b"] {
        let entry = find(unit);
        assert_eq!(
            entry.get("status").and_then(json::Json::text),
            Some("inconclusive"),
            "{raw}"
        );
        assert_eq!(
            entry.get("runs").and_then(json::Json::text),
            Some("base build failed"),
            "{raw}"
        );
    }
    assert_eq!(
        find("proves_boundary_10")
            .get("status")
            .and_then(json::Json::text),
        Some("confirmed-regression (assertion)"),
        "{raw}"
    );
    assert_eq!(
        find("weak_above_10")
            .get("status")
            .and_then(json::Json::text),
        Some("unchanged-behavior"),
        "{raw}"
    );
}
