use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str, source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "oracle-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let this = Self(path);
        this.write(
            "Cargo.toml",
            &format!("[package]\nname='{name}'\nversion='0.0.0'\nedition='2021'\n[workspace]\n"),
        );
        this.write("src/lib.rs", source);
        this
    }
    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn failing(&self, cmd: &str, args: &[&str]) -> String {
        let out = Command::new(cmd)
            .args(args)
            .current_dir(&self.0)
            .env_remove("CARGO_TARGET_DIR")
            .env("CARGO_NET_OFFLINE", "true")
            .env("CARGO_TERM_COLOR", "never")
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(if cmd == "cargo" { 101 } else { 1 }),
            "{out:?}"
        );
        String::from_utf8([out.stdout, out.stderr].concat()).unwrap()
    }
    fn compare(&self) -> (String, String) {
        let raw = self.failing("cargo", &["clippy", "--quiet"]);
        let packet = self.failing(env!("CARGO_BIN_EXE_fplint"), &[]);
        eprintln!(
            "{}: {} -> {} bytes\n{packet}",
            raw.lines().next().unwrap(),
            raw.len(),
            packet.len()
        );
        (raw, packet)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn borrow_beats_rustc_with_three_exact_sites() {
    let (raw, packet) = Fixture::new(
        "borrow",
        include_str!("../eval/corpus/cascades/borrow/src/lib.rs"),
    )
    .compare();
    for site in [
        "src/lib.rs:4:17",
        "src/lib.rs:5:5",
        "src/lib.rs:6:10",
        "name",
        "old",
        "new",
    ] {
        assert!(packet.contains(site), "{packet}");
    }
    assert!(packet.len() < 340 && raw.len() * 10 > packet.len() * 14);
    let mut word = false;
    let tokens = packet
        .chars()
        .filter(|c| {
            let next = c.is_alphanumeric() || *c == '_';
            let token = if next { !word } else { !c.is_whitespace() };
            word = next;
            token
        })
        .count();
    eprintln!("{tokens} lexical tokens");
    assert!(tokens <= 80);
}
#[test]
fn both_roots_get_their_resolved_declarations() {
    let ws=Fixture::new("app","pub fn call(client: helper_lib::Client) { helper_lib::compute_totl(&[]); client.send_btch(&[]); }");
    ws.write("Cargo.toml","[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n[workspace]\nexclude=['helper']\n[dependencies]\nhelper_lib={path='helper'}\n");
    ws.write(
        "helper/Cargo.toml",
        "[package]\nname='helper_lib'\nversion='3.2.1'\nedition='2021'",
    );
    ws.write("helper/src/lib.rs","pub fn compute_total(items: &[u64]) -> Result<u64, String> {Ok(items.iter().sum())} pub struct Client; impl Client {pub fn send_batch(&self, items: &[u64]) -> Result<u64, String> {compute_total(items)}}");
    let packet = ws.failing(env!("CARGO_BIN_EXE_fplint"), &[]);
    for sig in [
        "sig: helper_lib::compute_total(items: &[u64]) -> Result<u64, String>",
        "sig: helper_lib::Client::send_batch(&self, items: &[u64]) -> Result<u64, String>",
    ] {
        assert!(packet.contains(sig), "{packet}");
    }
}
#[test]
fn unresolved_import_absorbs_mixed_dependents() {
    let mut src = String::from("use missing::api::*;\npub fn run() {\n");
    for i in 0..16 {
        src.push_str(&format!("let _: Type{i} = make{i}();\n"));
    }
    src.push_str("1u8.extension_method();\n}");
    src.push_str("\npub mod available { pub mod api {\n");
    for i in 0..16 {
        src.push_str(&format!(
            "pub type Type{i}=(); pub fn make{i}()->Type{i} {{}}\n"
        ));
    }
    src.push_str("pub trait Ext {fn extension_method(self);} impl Ext for u8 {fn extension_method(self){}} }}");
    let ws = Fixture::new("mixed", &src);
    let (raw, packet) = ws.compare();
    for code in ["E0433", "E0425", "E0599"] {
        assert!(raw.contains(code), "{raw}");
    }
    assert!(
        packet.starts_with("E0433") && packet.contains("+33 cascade"),
        "{packet}"
    );
    assert_eq!(packet.lines().filter(|l| l.starts_with('E')).count(), 1);
    assert!(raw.len() >= 15 * packet.len(), "{raw}");
    assert_eq!(
        ws.failing(env!("CARGO_BIN_EXE_fplint"), &["--full"])
            .matches("error[")
            .count(),
        34
    );
    ws.write(
        "src/lib.rs",
        &src.replacen("use missing::", "use crate::available::", 1),
    );
    let repaired = Command::new("cargo")
        .args(["check", "--quiet", "--offline"])
        .current_dir(&ws.0)
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap();
    assert!(repaired.status.success(), "{repaired:?}");
}
#[test]
fn machine_applicable_fix_is_rendered() {
    let ws = Fixture::new("patch", "pub fn change() {let n=0; let _=n; n=1; let _=n;}");
    let packet = ws.failing(env!("CARGO_BIN_EXE_fplint"), &[]);
    assert!(
        packet.contains("fix:") && packet.contains("mut "),
        "{packet}"
    );
    assert!(packet.split("coverage:").next().unwrap().chars().count() <= 640);
}

#[test]
fn mismatch_uses_callee_and_groups_subsequent_inference_error() {
    let ws=Fixture::new("app","pub fn takes(n:u64) {}\npub fn run(){takes(\"bad\");}\npub fn infer(){let _values=Vec::new();}");
    let (raw, packet) = ws.compare();
    assert!(raw.contains("E0308") && raw.contains("E0282"));
    assert!(
        packet.contains("sig: app::takes(n:u64)") && packet.contains("+1 cascade"),
        "{packet}"
    );
}

#[test]
fn unresolved_type_gets_a_declaration_from_the_named_crate() {
    let ws=Fixture::new("app","pub mod model { pub struct Client; impl Client {pub fn start(){}} }\npub fn run(){model::Clent::start();}");
    let packet = ws.failing(env!("CARGO_BIN_EXE_fplint"), &[]);
    assert!(
        packet.contains("E0433") && packet.contains("app::model::Client"),
        "{packet}"
    );
}
