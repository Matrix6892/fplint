use std::{io::ErrorKind, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Workers,
    TimeoutMs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Missing,
    Io(ErrorKind),
    Syntax { line: usize },
    OutOfRange { field: Field },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub workers: u8,
    pub timeout_ms: u32,
}

pub fn load(path: &Path) -> Result<Config, Error> {
    todo!("read and classify input")
}

pub fn parse(input: &str) -> Result<Config, Error> {
    todo!("parse fields and preserve error taxonomy")
}
