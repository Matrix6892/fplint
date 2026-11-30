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
    todo!("decode frame")
}
