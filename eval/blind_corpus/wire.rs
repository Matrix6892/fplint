#[derive(Clone)]
pub struct Raw(u16);
#[derive(Deserialize)]
#[serde(try_from = "Raw")]
pub struct Domain(u16);
impl TryFrom<Raw> for Domain where Raw: Clone {
    type Error = ();
    fn try_from(raw: Raw) -> Result<Self, ()> {
        if raw.0 == 0 { Err(()) } else { Ok(Self(raw.0)) }
    }
}
