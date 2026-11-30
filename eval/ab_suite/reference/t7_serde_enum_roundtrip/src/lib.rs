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
        if !(1..=16).contains(&workers) {
            return Err(Error::WorkersOutOfRange);
        }
        let count = u8::try_from(workers).map_err(|_| Error::WorkersOutOfRange)?;
        Ok(Self::Running(Workers(count)))
    }

    pub fn from_json(input: &str) -> Result<Self, Error> {
        let body = trim_json(input);
        let body = body.strip_prefix('{').ok_or(Error::Syntax)?;
        let body = body.strip_suffix('}').ok_or(Error::Syntax)?;
        let mut state = None;
        let mut workers = None;
        for field in body.split(',') {
            let (key, value) = field.split_once(':').ok_or(Error::Syntax)?;
            let value = trim_json(value);
            match trim_json(key) {
                "\"state\"" if state.is_none() => state = Some(value),
                "\"workers\"" if workers.is_none() => workers = Some(value),
                _ => return Err(Error::Syntax),
            }
        }
        match (state, workers) {
            (Some("\"queued\""), None) => Ok(Self::Queued),
            (Some("\"done\""), None) => Ok(Self::Done),
            (Some("\"running\""), Some(digits)) => {
                if digits.is_empty()
                    || !digits.bytes().all(|byte| byte.is_ascii_digit())
                    || (digits.len() > 1 && digits.starts_with('0'))
                {
                    return Err(Error::Syntax);
                }
                let count = digits
                    .parse::<u64>()
                    .map_err(|_| Error::WorkersOutOfRange)?;
                Self::running(count)
            }
            _ => Err(Error::Syntax),
        }
    }

    pub fn to_json(&self) -> String {
        match self {
            Self::Queued => r#"{"state":"queued"}"#.into(),
            Self::Running(Workers(count)) => format!(r#"{{"state":"running","workers":{count}}}"#),
            Self::Done => r#"{"state":"done"}"#.into(),
        }
    }
}

fn trim_json(input: &str) -> &str {
    input.trim_matches([' ', '\n', '\r', '\t'])
}
