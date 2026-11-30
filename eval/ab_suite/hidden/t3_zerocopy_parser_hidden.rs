use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};
use t3_zerocopy_parser::*;
struct Counter;
thread_local! {static MEASURE:Cell<Option<usize>>=const{Cell::new(None)};}
fn count() {
    MEASURE.with(|n| {
        if let Some(v) = n.get() {
            n.set(Some(v + 1));
        }
    })
}
// Count fresh buffers, allowing Vec to grow its existing buffer via realloc.
unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count();
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        count();
        System.alloc_zeroed(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        System.realloc(p, l, n)
    }
}
#[global_allocator]
static ALLOC: Counter = Counter;
#[test]
fn values() {
    assert_eq!(
        parse_records("A=\nB_2=x=é\r\nC=3").unwrap(),
        [
            Record {
                key: "A",
                value: ""
            },
            Record {
                key: "B_2",
                value: "x=é\r"
            },
            Record {
                key: "C",
                value: "3"
            }
        ]
    );
    assert!(parse_records("").unwrap().is_empty());
}
#[test]
fn malformed() {
    for bad in ["", "lower=1", "A-B=x", "=1", "A", "_A=1", "7=X", "Á=z"] {
        let input = format!("GOOD=1\n{bad}\n");
        assert_eq!(parse_records(&input), Err(ParseError { line: 2 }));
    }
}
#[test]
fn borrowed_allocations() {
    let line = "KEY_2=some value\n";
    let input = line.repeat(1024);
    MEASURE.with(|n| n.set(Some(0)));
    let result = parse_records(&input);
    let allocations = MEASURE.with(|n| n.replace(None)).unwrap();
    let records = result.unwrap();
    assert_eq!(records.len(), 1024);
    assert_eq!(allocations, 1);
    for (index, r) in records.iter().enumerate() {
        let start = index * line.len();
        assert_eq!(r.key.as_ptr(), input[start..].as_ptr());
        assert_eq!(r.value.as_ptr(), input[start + 6..].as_ptr());
    }
}
