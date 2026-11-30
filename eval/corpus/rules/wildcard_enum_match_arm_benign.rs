pub enum Mode { A, B, C }
pub fn value(x: Mode) -> u8 { match x { Mode::A => 1, Mode::B | Mode::C => 2 } }
