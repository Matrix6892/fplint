#[derive(Deserialize)]
#[serde(try_from = "u8")]
enum Mode { A }
impl TryFrom<u8> for Mode {
    type Error = ();
    fn try_from(value: u8) -> Result<Self, ()> {
        match value { 1 => Ok(Mode::A), _ => Err(()) }
    }
}
