fn values(input: &[u8]) -> Vec<u8> {
    input.iter().copied().filter(|x| *x > 0).map(u8::from).take(3).rev().collect()
}
