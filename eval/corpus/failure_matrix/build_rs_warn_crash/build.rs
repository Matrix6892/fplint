#[expect(clippy::disallowed_methods, reason = "this fixture must exit after emitting an ordinary warning")]
fn main() {
    let unused = 17;
    std::process::exit(17);
}
