use std::collections::BTreeMap;
pub trait Sink {
    /// An error commits nothing for this call.
    fn write(&mut self, key: &str, value: u16) -> Result<(), String>;
}
#[derive(Debug, PartialEq, Eq)]
pub enum Cause {
    Missing,
    Corrupt,
    Sink(String),
}
#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub committed: usize,
    pub cause: Cause,
}
pub fn import(
    keys: &[&str],
    db: &BTreeMap<String, Vec<u8>>,
    sink: &mut impl Sink,
) -> Result<usize, Failure> {
    for (committed, &key) in keys.iter().enumerate() {
        let record = db.get(key).ok_or(Failure {
            committed,
            cause: Cause::Missing,
        })?;
        let bytes = record.as_slice().try_into().map_err(|_| Failure {
            committed,
            cause: Cause::Corrupt,
        })?;
        sink.write(key, u16::from_be_bytes(bytes))
            .map_err(|e| Failure {
                committed,
                cause: Cause::Sink(e),
            })?;
    }
    Ok(keys.len())
}
