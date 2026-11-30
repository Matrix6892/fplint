#[cfg(all(test, unix))]
mod unix_tests {
    #[test]
    fn empty_device() { assert!(std::fs::read("/dev/null").is_ok()); }
}
