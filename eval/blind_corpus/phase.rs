#[cfg_attr(feature="s", derive(Deserialize))]
pub enum Phase { Start, End }
impl TryFrom<u8> for Phase {
    type Error = ();
    fn try_from(tag: u8) -> Result<Self, ()> {
        match tag { 0 => Ok(Self::Start), 1 => Ok(Self::End), _ => Err(()) }
    }
}
