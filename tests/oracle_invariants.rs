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
    assert!(String::from_utf8(out.stdout).unwrap().contains("oracle-build-cause"));
}
#[test]
fn missing_explicit_path() {
    Workspace::new().run(&["--no-clippy", "missing.rs"], 2);
}
#[test]
fn package_selection() {
    let ws = Workspace::new();
    ws.write("Cargo.toml", "[workspace]\nmembers=['api','worker']\nresolver='2'");
    ws.package("api", "api", "", "");
    ws.package("worker", "worker", "", "pub struct Bad<'a>(pub &'a str);");
    ws.run(&["--", "-p", "api"], 0);
    ws.run(&["--", "-p", "worker"], 1);
    ws.run(&["--no-clippy", ".", "--", "-p", "worker"], 1);
}
#[test]
fn normal_dependency_even_when_renamed() {
    let ws = Workspace::new();
    ws.package(".", "domain", "[dependencies]\nrandom={package='rand',path='stub'}", "");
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
    assert_eq!(report.get("coverage").unwrap().get("files_scanned").unwrap().number(), Some(1));
    let encoded =
        json::object!(verdict=>json::escape_json_str("clean"), empty=>json::array(&[0],usize::to_string));
    assert_eq!(json::parse(&encoded).unwrap().get("verdict"), report.get("verdict"));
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
    ws.write("Cargo.toml", "[workspace]\nmembers=['api','worker']\nresolver='2'");
    ws.package("api", "api", "", "pub struct Borrow<'a>(pub &'a str);");
    ws.package("worker", "worker", "", "");
    ws.run(&["--no-clippy", "--", "--manifest-path", "worker/Cargo.toml"], 0);
    ws.run(&["--no-clippy", "--", "--manifest-path=api/Cargo.toml"], 1);
    ws.write("fplint.toml", "[rules]\nstruct-lifetime='advice'");
    let out = ws.run(&["--no-clippy", "--format", "json", "--", "-papi"], 0);
    let result = json::parse(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
    assert_eq!(result.get("findings").unwrap().items()[0].get("severity").unwrap().text(), Some("advice"));
    assert_eq!(
        result.get("coverage").unwrap().get("rendered_bytes").unwrap().number(),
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
    let out = Command::new(env!("CARGO_BIN_EXE_fplint")).arg("--no-clippy").current_dir(&ws.0).output();
    fs::set_permissions(&dir, saved).unwrap();
    if denied {
        assert_eq!(out.unwrap().status.code(), Some(2));
    }
}

#[test]
fn changed_includes_new_files_and_staged_uses_index() {
    let ws = Workspace::new();
    let git = |args: &[&str]| {
        assert!(Command::new("git").args(args).current_dir(&ws.0).status().unwrap().success())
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
    ws.write("lib.rs", "struct First<'a>(&'a str);\nstruct Second<'b>(&'b str);");
    let out = ws.run(&["--no-clippy", "--budget", "1", "--telemetry", "report.jsonl"], 1);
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
