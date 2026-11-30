#[derive(Deserialize)]
#[serde(try_from = "String")]
struct Email(String);
impl TryFrom<String> for Email where String: Sized {
    type Error = ();
    fn try_from(value: String) -> Result<Self, ()> {
        if value.contains('@') { Ok(Email(value)) } else { Err(()) }
    }
}
