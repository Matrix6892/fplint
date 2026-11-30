use crate::domain::{QuoteError, UnitPrice};

fn gross_total(price: UnitPrice, quantity: u32) -> Result<u32, QuoteError> {
    if quantity == 0 {
        return Err(QuoteError::ZeroQuantity);
    }
    price
        .cents()
        .checked_mul(quantity)
        .ok_or(QuoteError::Overflow)
}

pub fn quote(price: UnitPrice, quantity: u32) -> Result<u32, QuoteError> {
    gross_total(price, quantity)
}

pub fn quote_bulk(price: UnitPrice, quantity: u32) -> Result<u32, QuoteError> {
    let gross = gross_total(price, quantity)?;
    if quantity >= 10 {
        return Ok(gross - gross / 10);
    }
    Ok(gross)
}
