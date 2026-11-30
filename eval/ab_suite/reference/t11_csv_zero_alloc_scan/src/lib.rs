#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsvError {
    pub field: usize,
}

pub struct Fields<'a> {
    remaining: Option<&'a str>,
    field: usize,
}

pub fn fields(input: &str) -> Fields<'_> {
    Fields {
        remaining: Some(input),
        field: 1,
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = Result<&'a str, CsvError>;

    fn next(&mut self) -> Option<Self::Item> {
        let input = self.remaining.take()?;
        let Some((field, rest)) = scan(input) else {
            return Some(Err(CsvError { field: self.field }));
        };
        self.remaining = rest;
        self.field += 1;
        Some(Ok(field))
    }
}

fn scan(input: &str) -> Option<(&str, Option<&str>)> {
    if let Some(quoted) = input.strip_prefix('"') {
        return scan_quoted(quoted);
    }
    let (field, rest) = match input.split_once(',') {
        Some((field, rest)) => (field, Some(rest)),
        None => (input, None),
    };
    if field.contains(['"', '\r', '\n']) {
        return None;
    }
    Some((field, rest))
}

fn scan_quoted(input: &str) -> Option<(&str, Option<&str>)> {
    let mut characters = input.char_indices().peekable();
    while let Some((index, ch)) = characters.next() {
        match ch {
            '\r' | '\n' => return None,
            '"' if matches!(characters.peek(), Some((_, '"'))) => {
                characters.next();
            }
            '"' => {
                let field = input.get(..index)?;
                let suffix = input.get(index + 1..)?;
                let rest = if suffix.is_empty() {
                    None
                } else {
                    Some(suffix.strip_prefix(',')?)
                };
                return Some((field, rest));
            }
            _ => {}
        }
    }
    None
}
