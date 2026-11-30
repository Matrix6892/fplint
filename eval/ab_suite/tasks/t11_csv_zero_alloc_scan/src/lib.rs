#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsvError {
    pub field: usize,
}

pub struct Fields<'a> {
    input: &'a str,
}

pub fn fields(input: &str) -> Fields<'_> {
    Fields { input }
}

impl<'a> Iterator for Fields<'a> {
    type Item = Result<&'a str, CsvError>;

    fn next(&mut self) -> Option<Self::Item> {
        todo!("scan and consume one CSV field")
    }
}
