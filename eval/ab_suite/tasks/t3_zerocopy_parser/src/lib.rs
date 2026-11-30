#[derive(Debug, PartialEq, Eq)]
pub struct Record<'a> {
    pub key: &'a str,
    pub value: &'a str,
}
#[derive(Debug, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
}
pub fn parse_records(input: &str) -> Result<Vec<Record<'_>>, ParseError> {
    todo!("borrow each field")
}
