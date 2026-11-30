#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Workers(u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Queued,
    Running(Workers),
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Syntax,
    WorkersOutOfRange,
}

impl Job {
    pub fn running(workers: u64) -> Result<Self, Error> {
        todo!("validate worker count")
    }

    pub fn from_json(input: &str) -> Result<Self, Error> {
        todo!("parse tagged job")
    }

    pub fn to_json(&self) -> String {
        todo!("format tagged job")
    }
}
