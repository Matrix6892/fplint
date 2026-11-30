fn read_rows() -> std::io::Result<Vec<u8>> { Ok(Vec::new()) }

pub fn summarize() {
    let mut rows = read_rows();
    let _value = rows.len();
    let _value = rows.is_empty();
    let _value = rows.capacity();
    let _value = rows.clear();
    let _value = rows.pop();
    let _value = rows.reverse();
    let _value = rows.sort();
    let _value = rows.dedup();
    let _value = rows.shrink_to_fit();
    let _value = rows.first();
    let _value = rows.last();
    let _value = rows.contains(&0);
    let _value = rows.push(42);
    let _value = rows.as_slice();
    let _value = rows.as_mut_slice();
    let _value = rows.truncate(0);
}
