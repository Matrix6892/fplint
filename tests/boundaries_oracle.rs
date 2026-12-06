//! End-to-end acceptance tests for 0.9.0 compiler-enforced boundaries and transitive
//! `pure_crates` dependency allowlists (`fplint doctor`, `fplint init --boundaries`, `fplint check`).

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

struct Workspace(PathBuf);

impl Workspace {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "fplint-bounds-{label}-{}-{id}",
            std::process::id()
        ));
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
            .env("CARGO_INCREMENTAL", "0")
            .env("CARGO_PROFILE_DEV_DEBUG", "0")
            .args(args)
            .output()
            .unwrap()
    }

    fn run(&self, args: &[&str], expected: i32) -> String {
        let out = self.run_raw(args);
        assert_eq!(
            out.status.code(),
            Some(expected),
            "args={args:?}\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Core 0.9.0 acceptance contract:
/// Workspace `pure -> helper -> forbidden` where `forbidden` is feature-gated.
/// - With feature enabled (default or `--features pure/io`), `doctor` fails with exit 1
///   and reports the exact transitive chain `pure -> helper -> forbidden`.
/// - With feature disabled (`--no-default-features`), `doctor` clears the finding (exit 0).
/// - A forbidden crate present ONLY in `[dev-dependencies]` (on `pure` or `helper`) never blocks.
#[test]
fn doctor_reports_transitive_chain_respects_features_and_ignores_dev_dependencies() {
    let ws = Workspace::new("transitive-feature");
    ws.write("clippy.toml", include_str!("../clippy.toml"));
    ws.write(
        "fplint.toml",
        "pure_crates = [\"pure\"]\nforbidden_io_crates = [\"forbidden\", \"dev_io\"]\n",
    );
    ws.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"pure\", \"helper\", \"forbidden\", \"dev_io\"]\nresolver = \"2\"\n",
    );
    ws.write(
        "pure/Cargo.toml",
        "[package]\nname = \"pure\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [features]\ndefault = [\"io\"]\nio = [\"helper/io\"]\n\n\
         [dependencies]\nhelper = { path = \"../helper\", default-features = false }\n\n\
         [dev-dependencies]\ndev_io = { path = \"../dev_io\" }\n",
    );
    ws.write("pure/src/lib.rs", "pub fn val() -> u32 { helper::val() }\n");

    ws.write(
        "helper/Cargo.toml",
        "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [features]\nio = [\"dep:forbidden\"]\n\n\
         [dependencies]\nforbidden = { path = \"../forbidden\", optional = true }\n\n\
         [dev-dependencies]\ndev_io = { path = \"../dev_io\" }\n",
    );
    ws.write("helper/src/lib.rs", "pub fn val() -> u32 { 42 }\n");

    ws.write(
        "forbidden/Cargo.toml",
        "[package]\nname = \"forbidden\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    ws.write("forbidden/src/lib.rs", "pub fn touch() {}\n");

    ws.write(
        "dev_io/Cargo.toml",
        "[package]\nname = \"dev_io\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    ws.write("dev_io/src/lib.rs", "pub fn dev_helper() {}\n");

    // 1. Default features ON: pure -> helper -> forbidden is active -> exit 1 with full chain.
    let on_raw = ws.run(&["doctor", "--format", "json"], 1);
    let on = json::parse(&on_raw).unwrap();
    let findings = on.get("findings").unwrap().items();
    assert_eq!(findings.len(), 1, "dev_io must not be flagged: {on_raw}");
    let hint = findings[0].get("hint").and_then(json::Json::text).unwrap();
    assert!(
        hint.contains("pure -> helper -> forbidden"),
        "expected full chain in hint: {hint}"
    );
    assert!(
        on_raw.contains("boundary pure: path-heuristic"),
        "boundary must not be ambient-policy-checked when deps violate policy: {on_raw}"
    );

    // 2. Feature OFF (`--no-default-features`): forbidden is inactive -> exit 0, 0 findings!
    let off_raw = ws.run(
        &["doctor", "--format", "json", "--", "--no-default-features"],
        0,
    );
    let off = json::parse(&off_raw).unwrap();
    assert!(
        off.get("findings").unwrap().items().is_empty(),
        "expected zero findings when feature is off: {off_raw}"
    );

    // 3. Re-enable explicitly via `--features pure/io`: chain returns -> exit 1!
    let explicit_raw = ws.run(
        &[
            "doctor",
            "--format",
            "json",
            "--",
            "--no-default-features",
            "--features",
            "pure/io",
        ],
        1,
    );
    assert!(
        explicit_raw.contains("pure -> helper -> forbidden"),
        "{explicit_raw}"
    );
}

#[test]
fn pure_crate_allowlist_blocks_unlisted_transitive_crates() {
    let ws = Workspace::new("allowlist");
    ws.write("clippy.toml", include_str!("../clippy.toml"));
    ws.write(
        "fplint.toml",
        "pure_crates = [\"pure\"]\npure_crate_allowlist = [\"helper\"]\n",
    );
    ws.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"pure\", \"helper\", \"extra_util\"]\nresolver = \"2\"\n",
    );
    ws.write(
        "pure/Cargo.toml",
        "[package]\nname = \"pure\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nhelper = { path = \"../helper\" }\n",
    );
    ws.write("pure/src/lib.rs", "pub fn x() -> u8 { helper::x() }\n");
    ws.write(
        "helper/Cargo.toml",
        "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nextra_util = { path = \"../extra_util\" }\n",
    );
    ws.write("helper/src/lib.rs", "pub fn x() -> u8 { extra_util::x() }\n");
    ws.write(
        "extra_util/Cargo.toml",
        "[package]\nname = \"extra_util\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    ws.write("extra_util/src/lib.rs", "pub fn x() -> u8 { 1 }\n");

    let blocked = ws.run(&["doctor", "--format", "json"], 1);
    assert!(
        blocked.contains("pure -> helper -> extra_util") && blocked.contains("pure_crate_allowlist"),
        "{blocked}"
    );

    ws.write(
        "fplint.toml",
        "pure_crates = [\"pure\"]\npure_crate_allowlist = [\"helper\", \"extra_util\"]\n",
    );
    ws.run(&["doctor", "--format", "json"], 0);
}

#[test]
fn single_package_lib_and_bin_shared_dependencies_never_claim_ambient_checked() {
    let ws = Workspace::new("shared-lib-bin");
    ws.write("clippy.toml", include_str!("../clippy.toml"));
    ws.write(
        "fplint.toml",
        "pure_crates = [\"app\"]\nforbidden_io_crates = [\"net_stub\"]\n",
    );
    ws.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\nnet_stub = { path = \"net_stub\" }\n",
    );
    ws.write(
        "src/lib.rs",
        "#![forbid(unsafe_code)]\n\
         #![cfg_attr(not(test), forbid(clippy::disallowed_methods, clippy::disallowed_types, clippy::disallowed_macros))]\n\
         pub fn score(x: u32) -> u32 { x + 1 }\n",
    );
    ws.write("src/main.rs", "fn main() { let _ = app::score(1); }\n");
    ws.write(
        "net_stub/Cargo.toml",
        "[package]\nname = \"net_stub\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    ws.write("net_stub/src/lib.rs", "pub fn dial() {}\n");

    let raw = ws.run(&["doctor", "--format", "json"], 1);
    assert!(
        raw.contains("shared [dependencies] between lib and bin in package app"),
        "{raw}"
    );
    assert!(
        raw.contains("boundary app: path-heuristic") && !raw.contains("ambient-policy-checked"),
        "{raw}"
    );
}

#[test]
fn init_boundaries_scaffolds_pure_crate_doctor_verifies_and_clippy_enforces() {
    let ws = Workspace::new("init-boundaries");
    ws.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"pure\", \"shell\"]\nresolver = \"2\"\n",
    );
    ws.write("fplint.toml", "pure_crates = [\"pure\"]\n");
    ws.write(
        "pure/Cargo.toml",
        "[package]\nname = \"pure\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    ws.write(
        "pure/src/lib.rs",
        "use std::io::Write;\nuse std::time::{Duration, Instant};\n\
         pub fn pure_calc(now: Instant, clock: fn() -> Instant, out: &mut impl Write) -> std::io::Result<Duration> {\n\
             let later = clock();\n\
             out.write_all(b\"ok\")?;\n\
             Ok(later.saturating_duration_since(now))\n\
         }\n",
    );
    ws.write(
        "shell/Cargo.toml",
        "[package]\nname = \"shell\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\
         [dependencies]\npure = { path = \"../pure\" }\n",
    );
    ws.write(
        "shell/src/main.rs",
        "fn main() {\n\
             let now = std::time::Instant::now();\n\
             let mut buf = Vec::new();\n\
             if let Ok(d) = pure::pure_calc(now, std::time::Instant::now, &mut buf) {\n\
                 println!(\"{d:?}\");\n\
             }\n\
         }\n",
    );

    // 1. `fplint init --boundaries` scaffolds root clippy.toml + pure/clippy.toml (leaving shell unconstrained).
    let init_out = ws.run(&["init", "--boundaries"], 0);
    assert!(ws.0.join("clippy.toml").is_file());
    assert!(ws.0.join("pure/clippy.toml").is_file());
    assert!(!ws.0.join("shell/clippy.toml").is_file());
    assert!(init_out.contains("forbid(unsafe_code)"), "{init_out}");

    // 2. Before adding crate-root #![forbid(...)] attributes, doctor reports path-heuristic + exact missing items.
    let before = ws.run(&["doctor", "--format", "json"], 0);
    assert!(
        before.contains("boundary pure: path-heuristic")
            && before.contains("#![forbid(unsafe_code)]")
            && before.contains("clippy::disallowed_methods"),
        "{before}"
    );

    // 3. Add the crate-root attributes to pure/src/lib.rs: doctor upgrades to ambient-policy-checked!
    let pure_with_attrs = "#![forbid(unsafe_code)]\n\
        #![cfg_attr(not(test), forbid(clippy::disallowed_methods, clippy::disallowed_types, clippy::disallowed_macros))]\n\
        use std::io::Write;\nuse std::time::{Duration, Instant};\n\
        pub fn pure_calc(now: Instant, clock: fn() -> Instant, out: &mut impl Write) -> std::io::Result<Duration> {\n\
            let later = clock();\n\
            out.write_all(b\"ok\")?;\n\
            Ok(later.saturating_duration_since(now))\n\
        }\n";
    ws.write("pure/src/lib.rs", pure_with_attrs);

    let after = ws.run(&["doctor", "--format", "json"], 0);
    assert!(
        after.contains("boundary pure: ambient-policy-checked")
            && after.contains("residual exclusions"),
        "{after}"
    );

    // 4. Full `fplint check` with real Clippy passes on BOTH pure (explicit params) and shell (ambient I/O)!
    ws.run(&["check", "--", "--workspace"], 0);

    // 5. Sneaking ambient `std::env::var` into pure/src/lib.rs is blocked by Clippy (`exit 1`)!
    ws.write(
        "pure/src/lib.rs",
        &format!(
            "{pure_with_attrs}\npub fn leak() -> String {{ std::env::var(\"SECRET\").unwrap_or_else(|_| String::new()) }}\n"
        ),
    );
    let leak_out = ws.run(&["check", "--", "--workspace"], 1);
    assert!(
        leak_out.contains("std::env::var") || leak_out.contains("disallowed_methods"),
        "{leak_out}"
    );
}

#[test]
fn doctor_recognizes_workspace_lints_forbid_and_flags_deny_only() {
    let ws = Workspace::new("ws_lints");
    ws.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"core\"]\nresolver = \"2\"\n\n\
         [workspace.lints.rust]\nunsafe_code = \"forbid\"\n\n\
         [workspace.lints.clippy]\ndisallowed_methods = \"deny\"\ndisallowed_types = \"forbid\"\ndisallowed_macros = \"forbid\"\n",
    );
    ws.write("fplint.toml", "pure_crates = [\"core\"]\n");
    ws.write(
        "core/Cargo.toml",
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lints]\nworkspace = true\n",
    );
    ws.write("core/src/lib.rs", "pub fn ok(x: u32) -> u32 { x + 1 }\n");
    ws.run(&["init", "--boundaries"], 0);

    // With disallowed_methods = "deny", doctor stays path-heuristic and tells the user to raise deny -> forbid.
    let with_deny = ws.run(&["doctor", "--format", "json"], 0);
    assert!(
        with_deny.contains("boundary core: path-heuristic")
            && with_deny.contains("clippy::disallowed_methods is deny in Cargo.toml"),
        "{with_deny}"
    );

    // Raising disallowed_methods to "forbid" in [workspace.lints.clippy] upgrades to ambient-policy-checked
    // without needing redundant #![forbid(...)] attributes in core/src/lib.rs!
    ws.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"core\"]\nresolver = \"2\"\n\n\
         [workspace.lints.rust]\nunsafe_code = \"forbid\"\n\n\
         [workspace.lints.clippy]\ndisallowed_methods = \"forbid\"\ndisallowed_types = \"forbid\"\ndisallowed_macros = \"forbid\"\n",
    );
    let with_forbid = ws.run(&["doctor", "--format", "json"], 0);
    assert!(
        with_forbid.contains("boundary core: ambient-policy-checked"),
        "{with_forbid}"
    );
}
