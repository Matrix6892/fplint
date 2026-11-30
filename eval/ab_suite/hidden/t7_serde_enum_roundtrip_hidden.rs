use t7_serde_enum_roundtrip::{Error, Job};

#[test]
fn canonical_round_trip() {
    assert_eq!(Job::Queued.to_json(), r#"{"state":"queued"}"#);
    assert_eq!(Job::Done.to_json(), r#"{"state":"done"}"#);
    for count in 1..=16 {
        let job = Job::running(count).unwrap();
        let canonical = format!(r#"{{"state":"running","workers":{count}}}"#);
        assert_eq!(job.to_json(), canonical);
        assert_eq!(Job::from_json(&canonical), Ok(job));
        let reordered = format!("\t{{ \"workers\" : {count}, \"state\" : \"running\" }}\r\n");
        assert_eq!(Job::from_json(&reordered), Ok(job));
    }
}

#[test]
fn constructor_and_wire_reject_ranges() {
    for count in [0, 17, u64::MAX] {
        let wire = format!(r#"{{"state":"running","workers":{count}}}"#);
        assert_eq!(Job::running(count), Err(Error::WorkersOutOfRange));
        assert_eq!(Job::from_json(&wire), Err(Error::WorkersOutOfRange));
    }
    let overflow = r#"{"state":"running","workers":18446744073709551616}"#;
    assert_eq!(Job::from_json(overflow), Err(Error::WorkersOutOfRange));
}

#[test]
fn strict_wire_grammar() {
    for invalid in [
        r#"{"state":"running"}"#,
        r#"{"state":"running","workers":01}"#,
        r#"{"state":"running","workers":-1}"#,
        r#"{"state":"running","workers":1.0}"#,
        r#"{"state":"running","workers":1,"workers":2}"#,
        r#"{"state":"queued","state":"done"}"#,
        r#"{"state":"done","workers":1}"#,
        r#"{"state":"Done"}"#,
        r#"{"State":"done"}"#,
        r#"{"state":"d\u006fne"}"#,
        r#"{"state":"done",}"#,
        r#"{"state":"done"}{}"#,
        "\u{a0}{\"state\":\"done\"}",
    ] {
        assert_eq!(Job::from_json(invalid), Err(Error::Syntax), "{invalid}");
    }
}
