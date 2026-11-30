#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Syntax,
    Invalid,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Port(u16);
#[derive(Debug, PartialEq, Eq)]
pub struct Email(String);
impl TryFrom<u16> for Port {
    type Error = Error;
    fn try_from(n: u16) -> Result<Self, Error> {
        if n == 0 {
            return Err(Error::Invalid);
        }
        Ok(Self(n))
    }
}
impl Port {
    pub fn get(&self) -> u16 {
        self.0
    }
    pub fn unprivileged(n: u16) -> Result<Self, Error> {
        if n < 1024 {
            return Err(Error::Invalid);
        }
        Self::try_from(n)
    }
    pub fn from_json_str(s: &str, unprivileged: bool) -> Result<Self, Error> {
        let s = s.trim_matches([' ', '\n', '\t', '\r']);
        if s.is_empty()
            || !s.bytes().all(|b| b.is_ascii_digit())
            || (s.len() > 1 && s.starts_with('0'))
        {
            return Err(Error::Syntax);
        }
        let n = s.parse().map_err(|_| Error::Invalid)?;
        if unprivileged {
            Self::unprivileged(n)
        } else {
            Self::try_from(n)
        }
    }
}
impl TryFrom<String> for Email {
    type Error = Error;
    fn try_from(s: String) -> Result<Self, Error> {
        let (a, b) = s.split_once('@').ok_or(Error::Invalid)?;
        let valid = |part: &str| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        };
        if !valid(a) || !valid(b) {
            return Err(Error::Invalid);
        }
        Ok(Self(s))
    }
}
impl Email {
    pub fn get(&self) -> &str {
        &self.0
    }
    pub fn from_json_str(s: &str) -> Result<Self, Error> {
        let s = s.trim_matches([' ', '\n', '\t', '\r']);
        let inner = s
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .ok_or(Error::Syntax)?;
        if inner.chars().any(|c| c < ' ' || matches!(c, '"' | '\\')) {
            return Err(Error::Syntax);
        }
        Self::try_from(inner.to_owned())
    }
}
