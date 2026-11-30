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
    let input = std::fs::read_to_string(path).map_err(|error| {
        let kind = error.kind();
        if kind == ErrorKind::NotFound {
            Error::Missing
        } else {
            Error::Io(kind)
        }
    })?;
    parse(&input)
}

pub fn parse(input: &str) -> Result<Config, Error> {
    let mut workers = None;
    let mut timeout_ms = None;
    for (index, line) in input.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let syntax = Error::Syntax { line: index + 1 };
        let (key, value) = line.split_once('=').ok_or(syntax)?;
        let field = match key.trim() {
            "workers" if workers.is_none() => Field::Workers,
            "timeout_ms" if timeout_ms.is_none() => Field::TimeoutMs,
            _ => return Err(syntax),
        };
        let value = value.trim();
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(syntax);
        }
        let range = Error::OutOfRange { field };
        let value = value.parse::<u32>().map_err(|_| range)?;
        match field {
            Field::Workers if (1..=64).contains(&value) => {
                workers = Some(u8::try_from(value).map_err(|_| range)?);
            }
            Field::TimeoutMs if (10..=60_000).contains(&value) => timeout_ms = Some(value),
            Field::Workers | Field::TimeoutMs => return Err(range),
        }
    }
    Ok(Config {
        workers: workers.ok_or(Error::Missing)?,
        timeout_ms: timeout_ms.ok_or(Error::Missing)?,
    })
}
