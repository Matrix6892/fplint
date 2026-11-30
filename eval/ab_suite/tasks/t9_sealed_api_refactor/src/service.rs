use crate::domain::{QuoteError, UnitPrice};

pub fn quote(price: UnitPrice, quantity: u32) -> Result<u32, QuoteError> {
    Ok(price.cents().saturating_mul(quantity))
}

pub fn quote_bulk(price: UnitPrice, quantity: u32) -> Result<u32, QuoteError> {
    let gross = price.cents().saturating_mul(quantity);
    Ok(gross - gross / 10)
}
