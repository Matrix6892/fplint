#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuoteError {
    ZeroPrice,
    ZeroQuantity,
    Overflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitPrice(u32);

impl UnitPrice {
    pub fn new(cents: u32) -> Result<Self, QuoteError> {
        if cents == 0 {
            return Err(QuoteError::ZeroPrice);
        }
        Ok(Self(cents))
    }

    pub fn cents(&self) -> u32 {
        self.0
    }
}
