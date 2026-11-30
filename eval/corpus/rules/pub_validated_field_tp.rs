pub struct Port(pub u16);
impl TryFrom<u16> for Port {
    type Error = ();
    fn try_from(n: u16) -> Result<Self, ()> { if n > 0 { Ok(Port(n)) } else { Err(()) } }
}
