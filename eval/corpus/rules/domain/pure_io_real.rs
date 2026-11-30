async fn load() {
    let _response = ::reqwest::get("https://example.invalid").await;
    let _input = std::io::stdin();
    dbg!(42);
    let _data = std::fs::read("x");
}
