pub struct Token {
    pub raw: String,
}
impl TryFrom<String> for Token {
    type Error = ();
    fn try_from(raw: String) -> Result<Self, ()> {
        if raw.is_empty() { Err(()) } else { Ok(Self { raw }) }
    }
}
