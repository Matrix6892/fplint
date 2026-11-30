#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Truncated,
    Length,
    ZeroDivisor,
    SignedOverflow,
    UnsignedOverflow,
    OutOfRange,
}
pub fn decode(frame: &[u8], baseline: u32, reverse_scale: bool) -> Result<u32, Error> {
    let [high, low, body @ ..] = frame else {
        return Err(Error::Truncated);
    };
    let length = usize::from(u16::from_be_bytes([*high, *low]));
    if body.len() < length {
        return Err(Error::Truncated);
    }
    if length != 6 {
        return Err(Error::Length);
    }
    let &[a, b, c, d, e, f] = body else {
        return Err(Error::Length);
    };
    let divisor = i32::from(u16::from_be_bytes([e, f]));
    if divisor == 0 {
        return Err(Error::ZeroDivisor);
    }
    let divisor = if reverse_scale { -divisor } else { divisor };
    let q = i32::from_be_bytes([a, b, c, d])
        .checked_div(divisor)
        .ok_or(Error::SignedOverflow)?;
    if q < 0 {
        baseline
            .checked_sub(q.unsigned_abs())
            .ok_or(Error::OutOfRange)
    } else {
        baseline
            .checked_add(q.unsigned_abs())
            .ok_or(Error::UnsignedOverflow)
    }
}
