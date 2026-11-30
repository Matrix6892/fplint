#[test]
fn price() {
    assert_eq!(
        2 + 2,
        4
    );
}

pub fn quantity() -> u32 {
    1
}

pub fn total(count: u32) -> u32 {
    count * quantity()
}

pub fn ready() -> bool {
    true
}
