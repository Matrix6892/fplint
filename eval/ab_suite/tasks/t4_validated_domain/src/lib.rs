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
        todo!("validate")
    }
}
impl Port {
    pub fn get(&self) -> u16 {
        self.0
    }
    pub fn unprivileged(n: u16) -> Result<Self, Error> {
        todo!("apply policy")
    }
    pub fn from_json_str(s: &str, unprivileged: bool) -> Result<Self, Error> {
        todo!("decode port")
    }
}
impl TryFrom<String> for Email {
    type Error = Error;
    fn try_from(s: String) -> Result<Self, Error> {
        todo!("validate address")
    }
}
impl Email {
    pub fn get(&self) -> &str {
        &self.0
    }
    pub fn from_json_str(s: &str) -> Result<Self, Error> {
        todo!("decode email")
    }
}
