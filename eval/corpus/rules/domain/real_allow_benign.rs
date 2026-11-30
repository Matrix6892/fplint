fn read() {
    // fplint: allow(pure-io): migration adapter reads legacy snapshots
    let _result = std::fs::read("x");
}
