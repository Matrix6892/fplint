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
    let mut records = Vec::new();
    for (index, line) in input.split_terminator('\n').enumerate() {
        let err = || ParseError { line: index + 1 };
        let (key, value) = line.split_once('=').ok_or_else(err)?;
        let mut chars = key.bytes();
        if !chars.next().is_some_and(|b| b.is_ascii_uppercase())
            || !chars.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(err());
        }
        records.push(Record { key, value });
    }
    Ok(records)
}
