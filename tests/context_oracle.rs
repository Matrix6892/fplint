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
    process::Command,
    time::Instant,
};

fn run(bin: &Path, cwd: &Path, args: &[&str]) -> String {
    let out = Command::new(bin)
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn source_bytes(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() {
                source_bytes(&path)
            } else if path.extension().is_some_and(|x| x == "rs") {
                path.metadata().unwrap().len()
            } else {
                0
            }
        })
        .sum()
}

#[test]
fn release_map_compresses_src() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let target = Path::new(env!("CARGO_BIN_EXE_fplint"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    assert!(Command::new(env!("CARGO"))
        .current_dir(root)
        .args([
            "build",
            "--locked",
            "--release",
            "--bin",
            "fplint",
            "--target-dir"
        ])
        .arg(target)
        .status()
        .unwrap()
        .success());
    let bytes = source_bytes(&root.join("src"));
    let exe = target.join("release/fplint");
    // Warm the freshly compiled executable once so OS binary-scan overhead is excluded.
    let _ = run(&exe, root, &["--help"]);
    let start = Instant::now();
    let map = run(&exe, root, &["map", "src"]);
    let latency = start.elapsed();
    assert!(map.contains("src/domain/context.rs [PURE-DIR heuristic]") && map.contains("fn main()"));
    assert!(
        bytes >= 8 * u64::try_from(map.len()).unwrap(),
        "{bytes}/{}",
        map.len()
    );
    eprintln!("map: {bytes}/{} bytes, map_ms={:.3}", map.len(), latency.as_secs_f64() * 1000.0);
}

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
#[test]
fn sealed_packet_and_json_fit_the_budget() {
    let bin = Path::new(env!("CARGO_BIN_EXE_fplint"));
    let path = std::env::temp_dir().join(format!("context-oracle-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let dir = Fixture(path);
    fs::create_dir(dir.0.join("logic")).unwrap();
    fs::write(dir.0.join("fplint.toml"), "pure_dirs = [\"logic\"]\n").unwrap();
    fs::write(dir.0.join("logic/file.rs"),"pub enum Error { Bad(u8), Missing { id: usize } }\npub fn parse(x: u8) -> Result<(), Error> {\n todo!()\n}\n").unwrap();
    fs::write(
        dir.0.join("tests.rs"),
        "#[test] fn smoke() { assert!(parse(1).is_ok()); }",
    )
    .unwrap();
    run(bin, &dir.0, &["seal"]);
    let map = run(bin, &dir.0, &["map", "logic"]);
    assert!(map.contains("logic/file.rs [PURE-DIR heuristic]"));
    assert!(map.contains("1 pub enum Error [SEALED]"));
    assert!(map.contains("2 pub fn parse(x: u8) -> Result<(), Error> [SEALED] [OPEN todo!]"));
    let packet = run(bin, &dir.0, &["context", "logic/file.rs:3"]);
    for field in [
        "pub fn parse(x: u8) -> Result<(), Error>",
        "[SEALED]",
        "reopen",
        "policy: path-heuristic",
        "Bad",
        "Missing",
        "smoke",
        "[name-match]",
        "todo!",
    ] {
        assert!(packet.contains(field), "{field}: {packet}");
    }
    assert!(packet.len() <= 800);
    for cmd in [["context", "logic/file.rs:3"], ["map", "logic"]] {
        let output = run(bin, &dir.0, &[cmd[0], cmd[1], "--format", "json"]);
        json::parse(&output).unwrap();
    }
    let small = run(
        bin,
        &dir.0,
        &[
            "context",
            "logic/file.rs:3",
            "--format",
            "json",
            "--budget",
            "1",
        ],
    );
    assert!(small.len() <= 4);
    json::parse(&small).unwrap();
}

#[test]
fn graph_and_enriched_context_trace_callers_callees_and_transitive_effects() {
    let bin = Path::new(env!("CARGO_BIN_EXE_fplint"));
    let path = std::env::temp_dir().join(format!("graph-oracle-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(path.join("src/domain")).unwrap();
    fs::create_dir_all(path.join("src/shell")).unwrap();
    let dir = Fixture(path);
    fs::write(
        dir.0.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    fs::write(
        dir.0.join("src/lib.rs"),
        "pub mod domain;\npub mod helper;\npub mod shell;\n",
    )
    .unwrap();
    fs::write(
        dir.0.join("src/shell/disk.rs"),
        "use std::fs::read_to_string as load_text;\npub fn load_cfg(p: &str) -> String { load_text(p).unwrap_or_default() }\n",
    )
    .unwrap();
    fs::write(
        dir.0.join("src/helper.rs"),
        "use crate::shell::disk::load_cfg;\npub struct Rate(pub u32);\npub fn current_rate() -> Rate { let _ = load_cfg(\"rate\"); Rate(10) }\n",
    )
    .unwrap();
    fs::write(
        dir.0.join("src/domain/price.rs"),
        "use crate::helper::{current_rate, Rate};\npub fn quote(x: u32) -> u32 { let r: Rate = current_rate(); x + r.0 }\n#[test]\nfn quote_runs() { assert!(quote(1) >= 1); }\n",
    )
    .unwrap();

    // 1. `fplint graph` overview compact + JSON reports the transitive leak.
    let overview = run(bin, &dir.0, &["graph"]);
    assert!(overview.contains("1 leaks"), "{overview}");
    assert!(overview.contains("LEAK src/domain/price.rs:2"), "{overview}");
    let overview_json = run(bin, &dir.0, &["graph", "--format", "json"]);
    let parsed = json::parse(&overview_json).unwrap();
    assert_eq!(parsed.get("leaks").unwrap().items().len(), 1);

    // 2. `fplint graph <SYMBOL>` and `FILE:LINE` trace callers/callees/effects.
    let sym = run(bin, &dir.0, &["graph", "quote"]);
    assert!(sym.contains("TRANSITIVE:std::fs"), "{sym}");
    assert!(sym.contains("helper::current_rate"), "{sym}");
    assert!(sym.contains("quote_runs"), "{sym}");
    let by_loc = run(bin, &dir.0, &["graph", "src/helper.rs:3", "--format", "json"]);
    assert_eq!(json::parse(&by_loc).unwrap().items().len(), 1);

    // 3. Enriched `fplint context` includes effect status, callees, and fits within budget.
    let ctx = run(bin, &dir.0, &["context", "src/domain/price.rs:2"]);
    assert!(ctx.contains("effects: transitive(std::fs"), "{ctx}");
    assert!(ctx.contains("callees:"), "{ctx}");
    assert!(ctx.len() <= 800, "context exceeded 800B budget: {}", ctx.len());

    // 4. `fplint --no-clippy` flags `pure-transitive-effect` with exit code 1.
    let leak_check = Command::new(bin)
        .args(["--no-clippy"])
        .current_dir(&dir.0)
        .output()
        .unwrap();
    assert_eq!(leak_check.status.code(), Some(1), "{leak_check:?}");
    let stdout = String::from_utf8(leak_check.stdout).unwrap();
    assert!(stdout.contains("pure-transitive-effect"), "{stdout}");
    assert!(stdout.contains("src/domain/price.rs:2"), "{stdout}");

    // 5. `// fplint: allow(pure-transitive-effect): ...` suppresses cleanly without unused-allow.
    fs::write(
        dir.0.join("src/domain/price.rs"),
        "use crate::helper::{current_rate, Rate};\n// fplint: allow(pure-transitive-effect): legacy adapter migration in progress\npub fn quote(x: u32) -> u32 { let r: Rate = current_rate(); x + r.0 }\n",
    )
    .unwrap();
    let allowed = Command::new(bin)
        .args(["--no-clippy"])
        .current_dir(&dir.0)
        .output()
        .unwrap();
    assert_eq!(allowed.status.code(), Some(0), "{allowed:?}");
}
