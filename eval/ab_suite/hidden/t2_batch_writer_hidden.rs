use std::collections::BTreeMap;
use t2_batch_writer::*;
#[derive(Default)]
struct Journal {
    calls: usize,
    fail: Option<usize>,
    entries: Vec<(String, u16)>,
}
impl Sink for Journal {
    fn write(&mut self, key: &str, value: u16) -> Result<(), String> {
        self.calls += 1;
        if self.fail == Some(self.calls - 1) {
            return Err(format!("disk/{}", self.calls));
        }
        self.entries.push((key.into(), value));
        Ok(())
    }
}
fn db() -> BTreeMap<String, Vec<u8>> {
    [
        ("a".into(), vec![1, 2]),
        ("b".into(), vec![0, 5]),
        ("bad".into(), vec![0]),
    ]
    .into()
}
#[test]
fn sink_faults() {
    let keys = ["a", "b", "b", "a"];
    for at in [0, 2, 3] {
        let mut j = Journal {
            fail: Some(at),
            ..Default::default()
        };
        assert_eq!(
            import(&keys, &db(), &mut j),
            Err(Failure {
                committed: at,
                cause: Cause::Sink(format!("disk/{}", at + 1))
            })
        );
        assert_eq!(j.calls, at + 1);
        assert_eq!(
            j.entries,
            [
                ("a".into(), 258),
                ("b".into(), 5),
                ("b".into(), 5),
                ("a".into(), 258)
            ][..at]
        );
    }
}
#[test]
fn lookup_causes() {
    for (key, cause) in [("bad", Cause::Corrupt), ("absent", Cause::Missing)] {
        let mut j = Journal::default();
        assert_eq!(
            import(&["a", key, "b"], &db(), &mut j),
            Err(Failure {
                committed: 1,
                cause
            })
        );
        assert_eq!(j.calls, 1);
    }
}
#[test]
fn ordered_commit() {
    let mut j = Journal::default();
    assert_eq!(import(&[], &db(), &mut j), Ok(0));
    assert_eq!(import(&["b", "a", "a"], &db(), &mut j), Ok(3));
    assert_eq!(
        j.entries,
        [("b".into(), 5), ("a".into(), 258), ("a".into(), 258)]
    );
}
