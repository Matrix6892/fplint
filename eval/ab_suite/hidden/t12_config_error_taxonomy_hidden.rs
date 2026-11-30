use std::{fs, io::ErrorKind};
use t12_config_error_taxonomy::{load, parse, Config, Error, Field};

#[test]
fn grammar_and_missing() {
    assert_eq!(
        parse("# service\r\n\r\n timeout_ms = 060000 \r\n workers = 64"),
        Ok(Config {
            workers: 64,
            timeout_ms: 60_000
        }),
    );
    assert_eq!(parse("workers=1"), Err(Error::Missing));
    for bad in [
        "extra=1",
        "timeout_ms=",
        "timeout_ms=+10",
        "timeout_ms=10=11",
        "workers=0",
    ] {
        assert_eq!(
            parse(&format!("workers=1\n# comment\n\n{bad}")),
            Err(Error::Syntax { line: 4 })
        );
    }
}

#[test]
fn range_errors_name_the_first_failing_field() {
    for (input, field) in [
        ("workers=0\ntimeout_ms=9", Field::Workers),
        ("workers=65", Field::Workers),
        ("timeout_ms=9", Field::TimeoutMs),
        ("timeout_ms=60001", Field::TimeoutMs),
        ("timeout_ms=42949672960000", Field::TimeoutMs),
    ] {
        assert_eq!(parse(input), Err(Error::OutOfRange { field }));
    }
}

#[test]
fn load_distinguishes_missing_io_and_syntax() {
    let path = std::env::temp_dir().join(format!("t12-config-{}", std::process::id()));
    assert_eq!(load(&path), Err(Error::Missing));
    for (bytes, expected) in [
        (&[0xff][..], Err(Error::Io(ErrorKind::InvalidData))),
        (&b"workers?"[..], Err(Error::Syntax { line: 1 })),
        (
            &b"workers=1\ntimeout_ms=10"[..],
            Ok(Config {
                workers: 1,
                timeout_ms: 10,
            }),
        ),
    ] {
        fs::write(&path, bytes).unwrap();
        let result = load(&path);
        fs::remove_file(&path).unwrap();
        assert_eq!(result, expected);
    }
}
