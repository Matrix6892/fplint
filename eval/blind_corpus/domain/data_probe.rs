#![cfg(test)]
pub fn golden() -> std::io::Result<Vec<u8>> {
    std::fs::read("tests/golden.bin")
}
