#[cfg(unix)]
use std::process::Stdio;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    time::Instant,
};

struct Repo(PathBuf);
#[expect(
    clippy::disallowed_types,
    reason = "each scenario owns the verifier budget from launch through exit; the contention scenario starts its two verifiers under one guard"
)]
static VERIFY: Mutex<()> = Mutex::new(());
impl Drop for Repo {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
impl Repo {
    fn new(old: &str, new: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "cf-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let repo = Self(dir);
        fs::create_dir(repo.0.join("src")).unwrap();
        fs::write(
            repo.0.join("Cargo.toml"),
            "[package]\nname='sales'\nversion='0.1.0'\nedition='2021'\n",
        )
        .unwrap();
        repo.git(&["init", "-q"]);
        for source in [old, new] {
            fs::write(repo.0.join("src/lib.rs"), source).unwrap();
            repo.git(&["add", "."]);
            repo.git(&["commit", "-qm", "snapshot"]);
        }
        repo
    }
    fn git(&self, args: &[&str]) {
        assert!(Command::new("git")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@localhost",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "core.hooksPath=/dev/null"
            ])
            .args(args)
            .current_dir(&self.0)
            .status()
            .unwrap()
            .success());
    }
    fn verify(&self, code: i32) -> String {
        let _guard = VERIFY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        checked_output(self.command("--counterfactual").output().unwrap(), code)
    }
    fn command(&self, mode: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fplint"));
        command
            .args(["verify", mode, "--base", "HEAD~1", "--jobs", "2"])
            .current_dir(&self.0);
        command
    }
}
fn checked_output(output: Output, code: i32) -> String {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(code), "{text}");
    text
}
const BASE: &str = "pub fn discount(n:u32)->bool { n > 10 }";
fn fixed(n: u32) -> String {
    format!("pub fn discount(n:u32)->bool {{ n >= 10 }} #[cfg(test)] mod sale {{ #[test] fn boundary() {{ assert!(super::discount({n})); }} }}")
}
#[test]
fn real_same_line_regression() {
    let text = Repo::new(BASE, &fixed(10)).verify(0);
    assert!(
        text.contains("ConfirmedRegression") && text.contains("sale::boundary") && text.contains("1 killed"),
        "{text}"
    );
}
#[test]
fn weak_test_still_passes_on_base() {
    let base = format!("{BASE} #[test] fn interior() {{ assert!(discount(13)); }}");
    let candidate = format!("{} #[test] fn interior() {{ assert!(discount(12)); }}", fixed(10));
    let repo = Repo::new(&base, &candidate);
    fs::write(
        repo.0.join("fplint.toml"),
        "[rules]\nfailed-to-fail-on-base=\"off\"\n",
    )
    .unwrap();
    let text = repo.verify(1);
    assert!(
        text.contains("test interior still passes on base HEAD~1")
            && text.contains("FailedToFailOnBase")
            && text.contains("ConfirmedRegression")
            && text.contains("0 survived"),
        "{text}"
    );
}
#[test]
fn new_api_falls_back_to_mutation() {
    let text = Repo::new("", &fixed(11)).verify(1);
    assert!(text.contains("Inconclusive") && text.contains(">= → >"), "{text}");
}
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.file_name().is_some_and(|name| name == ".git") {
            let index = path.join("index");
            files.push((index.clone(), fs::read(index).unwrap()));
            continue;
        }
        if path.is_dir() {
            files.extend(snapshot(&path));
        } else {
            files.push((path.clone(), fs::read(path).unwrap()));
        }
    }
    files.sort();
    files
}
#[test]
fn workspace_and_index_remain_byte_identical() {
    let repo = Repo::new(
        BASE,
        r#"
pub fn discount(n: u32) -> bool { n >= 10 && n <= 20 }
#[test] fn edges() {
    assert!(discount(10) && discount(20));
    assert!(!discount(9) && !discount(21));
}
"#,
    );
    fs::write(repo.0.join("untracked"), b"sentinel").unwrap();
    let before = snapshot(&repo.0);
    assert!(repo.verify(0).contains("3 killed"));
    let after = snapshot(&repo.0);
    assert_eq!(
        before.iter().map(|f| &f.0).collect::<Vec<_>>(),
        after.iter().map(|f| &f.0).collect::<Vec<_>>()
    );
    for ((path, old), (_, new)) in before.iter().zip(after) {
        assert!(old == &new, "changed {}", path.display());
    }
}

#[test]
fn full_suite_failure_blocks_even_when_the_changed_test_kills_the_mutant() {
    let legacy = "#[test] fn legacy() { assert!(!discount(10)); }";
    let repo = Repo::new(&format!("{BASE} {legacy}"), &format!("{} {legacy}", fixed(10)));
    assert!(repo.verify(2).contains("baseline cargo test"));
}

fn boundary_fixture(count: usize, covered: usize) -> Repo {
    use std::fmt::Write;
    let mut candidate = String::new();
    for n in 0..count {
        writeln!(candidate, "pub fn bound_{n}(x: u32) -> bool {{ x >= 10 }}").unwrap();
    }
    let original = candidate.replace(">=", ">");
    let mut tests = String::from("#[test] fn boundary() {\n");
    for n in 0..covered {
        writeln!(tests, "assert!(bound_{n}(10));").unwrap();
    }
    tests.push_str("}\n");
    Repo::new(&(original + &tests), &(candidate + &tests))
}

#[test]
fn schema_performance_and_unchanged_workspace() {
    let _guard = VERIFY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // MSVC link.exe + PDB + antivirus scan adds ~1.2s fixed overhead per newly linked PE binary on Windows.
    let limits = if cfg!(windows) {
        [(8, 4.0), (24, 5.0)]
    } else {
        [(8, 2.0), (24, 2.5)]
    };
    for (count, limit) in limits {
        let repo = boundary_fixture(count, count);
        let before = snapshot(&repo.0);
        let started = Instant::now();
        let text = checked_output(repo.command("--mutate").output().unwrap(), 0);
        let seconds = started.elapsed().as_secs_f64();
        eprintln!("{count} mutants in {seconds:.3}s");
        assert!(text.contains(&format!("{count} killed, 0 survived")), "{text}");
        assert!(
            text.contains(&format!(
                "{count} schema executions in 1 batches, 0 individual compilations"
            )),
            "{text}"
        );
        assert_eq!(before, snapshot(&repo.0));
        assert!(
            seconds <= limit,
            "{count} mutants took {seconds:.3}s, limit {limit}s"
        );
    }
}

#[cfg(unix)]
#[test]
fn concurrent_verifiers_ignore_callers_package_cache_lock() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::symlink;
    let _guard = VERIFY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let caller = Repo::new("", "// caller home");
    let real_home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let rustup_home = std::env::var_os("RUSTUP_HOME").map_or_else(|| real_home.join(".rustup"), PathBuf::from);
    symlink(real_home.join(".local"), caller.0.join(".local")).unwrap();
    let cargo_home = caller.0.join(".cargo");
    fs::create_dir(&cargo_home).unwrap();
    let mut lock = Command::new("flock")
        .arg(cargo_home.join(".package-cache"))
        .args(["sh", "-c", "echo ready; cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(lock.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "ready");
    let repo = boundary_fixture(8, 7);
    let before = snapshot(&repo.0);
    let start = || {
        repo.command("--mutate")
            .env("HOME", &caller.0)
            .env("RUSTUP_HOME", &rustup_home)
            .env_remove("CARGO_HOME")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = start();
    let second = start();
    let outputs = [
        first.wait_with_output().unwrap(),
        second.wait_with_output().unwrap(),
    ];
    drop(lock.stdin.take());
    assert!(lock.wait().unwrap().success());
    for output in outputs {
        let text = checked_output(output, 1);
        assert!(
            text.contains("7 killed, 1 survived") && text.contains("0 uncompilable, 0 timed out"),
            "{text}"
        );
        assert!(!text.contains("Blocking waiting"), "{text}");
    }
    assert_eq!(before, snapshot(&repo.0));
}

#[test]
fn failed_schema_compilation_rechecks_every_member_individually() {
    let _guard = VERIFY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let tests = r#"
pub struct Number(bool);
impl Number {
    fn checked_add(&self, _n: u32) -> bool { self.0 }
}
#[test] fn boundary() {
    assert!(gate(Number(true)));
    assert!(!gate(Number(false)));
    assert!(not_set());
}
"#;
    let repo = Repo::new(
        &format!("pub fn gate(x: Number) -> bool {{ x.checked_add(0) }}\npub fn not_set() -> bool {{ !true }}\n{tests}"),
        &format!("pub fn gate(x: Number) -> bool {{ x.checked_add(1) && true }}\npub fn not_set() -> bool {{ !false }}\n{tests}"),
    );
    let text = checked_output(repo.command("--mutate").output().unwrap(), 2);
    assert!(
        text.contains("3 killed, 0 survived") && text.contains("1 uncompilable, 0 timed out"),
        "{text}"
    );
    assert!(
        text.contains("2 schema executions in 2 batches, 2 individual compilations"),
        "{text}"
    );
}

#[test]
fn a_doctest_can_be_the_only_test_that_kills_a_mutant() {
    let _guard = VERIFY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let doc = "/// ```\n/// assert!(sales::discount(10));\n/// ```\n";
    let repo = Repo::new(
        &format!("{doc}{BASE}"),
        &format!("{doc}pub fn discount(n:u32)->bool {{ n >= 10 }}"),
    );
    let text = checked_output(repo.command("--mutate").output().unwrap(), 0);
    assert!(text.contains("1 killed, 0 survived"), "{text}");
    assert!(
        text.contains("0 schema executions in 0 batches, 1 individual compilations"),
        "{text}"
    );
}

#[test]
fn schema_runs_on_multi_crate_workspace_with_dependencies_and_doc_comments() {
    let _guard = VERIFY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = std::env::temp_dir().join(format!("cf-multidep-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("helper/src")).unwrap();
    fs::create_dir_all(dir.join("app/src")).unwrap();
    let repo = Repo(dir);
    fs::write(
        repo.0.join("Cargo.toml"),
        "[workspace]\nmembers = [\"helper\", \"app\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    fs::write(
        repo.0.join("helper/Cargo.toml"),
        "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        repo.0.join("helper/src/lib.rs"),
        "/// Shared threshold helper.\npub fn min_order() -> u32 { 10 }\n",
    )
    .unwrap();
    fs::write(
        repo.0.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nhelper = { path = \"../helper\" }\n",
    )
    .unwrap();
    repo.git(&["init", "-q"]);
    fs::write(
        repo.0.join("app/src/lib.rs"),
        "/// Checks discount eligibility.\npub fn eligible(n: u32) -> bool { n > helper::min_order() }\n",
    )
    .unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-qm", "base"]);
    fs::write(
        repo.0.join("app/src/lib.rs"),
        "/// Checks discount eligibility.\npub fn eligible(n: u32) -> bool { n >= helper::min_order() }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn accepts_exact_threshold() {\n        assert!(super::eligible(10));\n        assert!(!super::eligible(9));\n    }\n}\n",
    )
    .unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-qm", "fix"]);

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fplint"));
    cmd.args(["verify", "--mutate", "--base", "HEAD~1", "--jobs", "2", "--", "-p", "app"])
        .current_dir(&repo.0);
    let text = checked_output(cmd.output().unwrap(), 0);
    assert!(text.contains("1 killed, 0 survived"), "{text}");
    assert!(
        text.contains("1 schema executions in 1 batches, 0 individual compilations"),
        "expected Mutant Schemata on multi-dep workspace with /// doc comments: {text}"
    );
}
