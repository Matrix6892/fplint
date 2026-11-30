pub struct Row { pub name: String }
fn emit(name: &str) { println!("{name}"); }
pub fn append(rows: &mut Vec<Row>, i: usize, x: Row) {
    let name = &rows[i].name;
    rows.push(x);
    emit(name);
}
