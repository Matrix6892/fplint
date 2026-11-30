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
fn release_map_compresses_src_within_fifty_ms() {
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
    let start = Instant::now();
    let map = run(&target.join("release/fplint"), root, &["map", "src"]);
    let latency = start.elapsed();
    assert!(map.contains("src/domain/context.rs [PURE]") && map.contains("fn main()"));
    assert!(
        bytes >= 8 * u64::try_from(map.len()).unwrap(),
        "{bytes}/{}",
        map.len()
    );
    assert!(latency.as_millis() < 50, "{latency:?}");
    eprintln!("map: {bytes}/{} bytes, {latency:?}", map.len());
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
    assert!(map.contains("logic/file.rs [PURE]"));
    assert!(map.contains("1 pub enum Error [SEALED]"));
    assert!(map.contains("2 pub fn parse(x: u8) -> Result<(), Error> [SEALED] [OPEN todo!]"));
    let packet = run(bin, &dir.0, &["context", "logic/file.rs:3"]);
    for field in [
        "pub fn parse(x: u8) -> Result<(), Error>",
        "[SEALED]",
        "reopen",
        "PURE",
        "Bad",
        "Missing",
        "smoke",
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
