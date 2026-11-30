use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Project(PathBuf);
impl Project {
    fn new() -> Self {
        let p = Self(std::env::temp_dir().join(format!(
            "seal-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )));
        fs::create_dir(&p.0).unwrap();
        p
    }
    fn write(&self, file: &str, src: &str) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, src).unwrap();
    }
    fn run(&self, args: &[&str], code: i32) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_fplint"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn seal_reopen_is_a_single_transition() {
    let p = Project::new();
    p.write("api.rs", "pub(crate) fn parse(x:u8) {}");
    p.write(
        "user.rs",
        "fn caller(){\n crate::api::parse(0);\n // parse(1)\n}",
    );
    p.run(&["seal"], 0);
    p.write(
        "api.rs",
        "// docs\npub (crate) fn parse (x : u8) {/* changed */}",
    );
    p.run(&["seal", "--check"], 0);
    p.write("api.rs", "pub(crate) fn parse(x:u16) {}");
    let out = p.run(&["seal", "--check"], 1);
    assert!(
        out.contains("user.rs:2")
            && !out.contains("user.rs:3")
            && out.contains("u16")
            && out.contains("u8")
    );
    assert!(p.run(&["--no-clippy"], 1).contains("reopen"));
    p.run(&["seal"], 1);
    p.run(
        &["seal", "--reopen", "parse", "--reason", "larger frames"],
        0,
    );
    assert!(fs::read_to_string(p.0.join(".fplint-seal.json"))
        .unwrap()
        .contains("larger frames"));
    p.run(&["seal", "--check"], 0);
    p.write("api.rs", "");
    p.run(&["seal", "--check"], 1);
}

#[test]
fn checklist_joins_seals_and_test_references() {
    let p = Project::new();
    p.write("api.rs", "pub fn parse(){todo!()}\nfn apply(){unimplemented!()}\n#[cfg(test)] mod tests { #[test] fn smoke(){ assert_eq!(parse(), ()); } }");
    p.run(&["seal"], 0);
    let out = p.run(&["obligations"], 1);
    assert!(
        out.contains("parse (api.rs:1, sealed, tested)")
            && out.contains("apply (api.rs:2, UNSEALED, UNTESTED!)"),
        "{out}"
    );
    assert!(p
        .run(&["obligations", "--format", "json"], 1)
        .contains("\"contract_sealed\":true"));
    p.write("api.rs", "pub fn parse() {}");
    p.run(&["obligations"], 0);
}

#[test]
fn telemetry_compares_real_consecutive_sources() {
    let p = Project::new();
    let args = ["--no-clippy", "--telemetry", "events.jsonl"];
    p.write("api.rs", "pub fn parse(x:u8) {}\nfn later() {}");
    p.run(&args, 0);
    p.write("api.rs", "pub fn parse(x:u16) {}\nfn later() {}");
    p.run(&args, 0);
    let log = fs::read_to_string(p.0.join("events.jsonl")).unwrap();
    let second = log.lines().nth(1).unwrap();
    assert!(
        second.contains("\"reopened_signatures\":1") && !second.contains("\"backtrack_tokens\":0")
    );
    let stats = p.run(&["stats", "events.jsonl"], 0);
    assert!(
        stats.contains("Backtrack Depth (mean / max / p90): 5.0 / 10 / 10 tokens") && stats.contains("Reopened Contracts: 1"),
        "{stats}"
    );
}

#[test]
fn partial_updates_preserve_other_seals_and_exclusions() {
    let p = Project::new();
    p.write("fplint.toml", "exclude = [\"generated\"]");
    p.write("generated/g.rs", "pub struct Ignored;");
    p.write("a.rs", "pub struct A;");
    p.write("b.rs", "pub struct B;");
    p.run(&["seal", "a.rs"], 0);
    assert!(p
        .run(&["seal", "--check"], 0)
        .contains("added pub struct B"));
    p.run(&["seal", "b.rs"], 0);
    let manifest = fs::read_to_string(p.0.join(".fplint-seal.json")).unwrap();
    assert!(!manifest.contains("Ignored"));
    p.write("a.rs", "");
    p.run(&["seal", "--check"], 1);
    p.run(&["seal", "--reopen", "A", "--reason", "obsolete"], 0);
    p.write("a.rs", "pub struct A;");
    p.run(&["seal"], 0);
    p.write("a.rs", "");
    p.run(&["seal", "--check"], 1);
}

#[test]
fn integration_tests_and_quoted_calls_are_distinguished() {
    let p = Project::new();
    p.write(
        "src/lib.rs",
        "pub fn used(){todo!()}\npub fn unused(){todo!()}\nfn quote(){stringify!(unused());}",
    );
    p.write(
        "tests/smoke.rs",
        "use library::used as check; #[test] fn smoke(){ check(); }",
    );
    let out = p.run(&["obligations", "src"], 1);
    assert!(
        out.contains("used (src/lib.rs:1, UNSEALED, tested)")
            && out.contains("unused (src/lib.rs:2, UNSEALED, UNTESTED!)"),
        "{out}"
    );
}

#[test]
fn cfg_alternatives_and_multiline_declarations() {
    let p = Project::new();
    let src = "#[cfg(unix)] pub fn read(x:u8){} #[cfg(windows)] pub fn read(x:u16){}";
    p.write("lib.rs", src);
    p.run(&["seal"], 0);
    p.write("lib.rs", &src.replace("u8)", "u8,\n)"));
    p.run(&["seal", "--check"], 0);
    p.write("lib.rs", &src.replace("u16", "u32"));
    p.run(
        &[
            "seal",
            "--reopen",
            "read",
            "--reason",
            "widen Windows input",
        ],
        0,
    );
    p.run(&["seal", "--check"], 0);
}
