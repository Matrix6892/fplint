use t4_validated_domain::*;
#[test]
fn port_parity() {
    for n in [0, 1, 80, 1023, 1024, 65534, 65535]
        .into_iter()
        .chain((0..64).map(|i| i * 997))
    {
        for policy in [false, true] {
            let direct = if policy {
                Port::unprivileged(n)
            } else {
                Port::try_from(n)
            }
            .map(|p| p.get());
            assert_eq!(
                direct,
                if n == 0 || (policy && n < 1024) {
                    Err(Error::Invalid)
                } else {
                    Ok(n)
                }
            );
            assert_eq!(
                Port::from_json_str(&format!(" \t{n}\r\n"), policy).map(|p| p.get()),
                direct
            );
        }
    }
}
#[test]
fn malformed() {
    for s in [
        "", "00", "+1", "-2", "1.0", "1e2", "true", "１", "\u{a0}80", "null", "\"80\"",
    ] {
        assert_eq!(Port::from_json_str(s, false), Err(Error::Syntax));
    }
    for s in ["65536", "1000000000000000000000"] {
        assert_eq!(Port::from_json_str(s, false), Err(Error::Invalid));
    }
    for s in ["foo", "\"", "null", "\"a\\b@c\"", "\"a@b\"x", "\"a\t@b\""] {
        assert_eq!(Email::from_json_str(s), Err(Error::Syntax));
    }
}
#[test]
fn email_parity() {
    for i in 0..50 {
        for (value, valid) in [
            (format!("a_{i}@X.y-9"), true),
            (format!("a{i}@@x"), false),
            (format!("@{i}"), false),
            (format!("a{i}@"), false),
            (format!("a@b {i}"), false),
            (format!("é{i}@x"), false),
        ] {
            let direct = Email::try_from(value.clone());
            assert_eq!(
                direct.as_ref().map(|x| x.get()),
                if valid {
                    Ok(value.as_str())
                } else {
                    Err(&Error::Invalid)
                }
            );
            assert_eq!(Email::from_json_str(&format!(" \"{value}\" ")), direct);
        }
    }
}

// Compile a downstream consumer against the library under test. A passing control
// distinguishes genuine encapsulation from a missing compiler or library.
#[test]
fn opaque_fields() {
    use std::{fs, process::Command};
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("visibility");
    fs::create_dir_all(dir.join("src")).unwrap();
    let root = env!("CARGO_MANIFEST_DIR");
    fs::write(dir.join("Cargo.toml"), format!(
        "[package]\nname='visibility_probe'\nversion='0.0.0'\nedition='2021'\n[workspace]\n[dependencies]\nt4_validated_domain={{path={root:?}}}\n"
    )).unwrap();
    let check = |body: &str| {
        fs::write(dir.join("src/lib.rs"), format!("use t4_validated_domain::{{Port, Email}}; pub fn check(p: Port, e: Email) {{ {body} }}")).unwrap();
        Command::new(env!("CARGO"))
            .current_dir(&dir)
            .args(["check", "--offline", "--quiet"])
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .output()
            .unwrap()
    };
    assert!(check("let _ = (p.get(), e.get());").status.success());
    for field in ["p.0", "e.0"] {
        let result = check(&format!("let _ = {field};"));
        let err = String::from_utf8(result.stderr).unwrap();
        assert!(
            !result.status.success() && (err.contains("E0616") || err.contains("E0609")),
            "{field}: {err}"
        );
    }
}
