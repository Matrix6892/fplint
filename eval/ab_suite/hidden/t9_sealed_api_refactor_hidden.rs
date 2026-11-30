use t9_sealed_api_refactor::{
    domain::{QuoteError, UnitPrice},
    service::{quote, quote_bulk},
};

#[test]
fn discount_boundary_and_rounding() {
    let price = UnitPrice::new(13).unwrap();
    assert_eq!(quote(price, 9), Ok(117));
    assert_eq!(quote_bulk(price, 9), Ok(117));
    assert_eq!(quote_bulk(price, 10), Ok(117));
    assert_eq!(quote_bulk(price, 11), Ok(129));
}

#[test]
fn validates_before_arithmetic() {
    assert_eq!(UnitPrice::new(0), Err(QuoteError::ZeroPrice));
    let price = UnitPrice::new(u32::MAX).unwrap();
    for calculate in [quote, quote_bulk] {
        assert_eq!(calculate(price, 0), Err(QuoteError::ZeroQuantity));
        assert_eq!(calculate(price, 1), Ok(u32::MAX));
        assert_eq!(calculate(price, 2), Err(QuoteError::Overflow));
    }
}
