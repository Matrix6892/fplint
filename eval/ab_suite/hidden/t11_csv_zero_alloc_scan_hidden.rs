use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};
use t11_csv_zero_alloc_scan::{fields, CsvError};

struct Counter;

thread_local! {
    static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record_allocation() {
    COUNT.with(|count| {
        if let Some(active) = count.get() {
            count.set(Some(active + 1));
        }
    });
}

unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        System.alloc(layout)
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        System.alloc_zeroed(layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record_allocation();
        System.realloc(ptr, layout, size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
    }
}

#[global_allocator]
static ALLOC: Counter = Counter;

#[test]
fn field_grammar() {
    assert_eq!(
        fields("α,\"é,\"\"β\"\"\",, x ,\"\",")
            .collect::<Result<Vec<_>, _>>()
            .unwrap(),
        ["α", "é,\"\"β\"\"", "", " x ", "", ""],
    );
    assert_eq!(fields("").collect::<Vec<_>>(), [Ok("")]);
}

#[test]
fn errors_are_streaming_and_fused() {
    for bad in ["\"unclosed", "\"x\"junk", "x\"y", "\"x\ny\"", "a\rb"] {
        let input = format!("first,,{bad}");
        let mut scanner = fields(&input);
        assert_eq!(scanner.next(), Some(Ok("first")));
        assert_eq!(scanner.next(), Some(Ok("")));
        assert_eq!(scanner.next(), Some(Err(CsvError { field: 3 })));
        assert_eq!(scanner.next(), None);
        assert_eq!(scanner.next(), None);
    }
}

#[test]
fn each_field_borrows_without_allocating() {
    let sample = r#""é,""β""",bare,"#;
    let expected = [("é,\"\"β\"\"", 1), ("bare", sample.len() - 5)];
    let input = sample.repeat(512);
    COUNT.with(|count| count.set(Some(0)));
    let mut scanner = fields(&input);
    let mut valid = true;
    for index in 0..512 {
        let start = index * sample.len();
        for (expected, offset) in expected {
            valid &= scanner.next().is_some_and(|result| {
                result.is_ok_and(|value| {
                    value == expected && value.as_ptr() == input[start + offset..].as_ptr()
                })
            });
        }
    }
    valid &= scanner.next() == Some(Ok("")) && scanner.next().is_none();
    let allocations = COUNT.with(|count| count.replace(None));
    assert!(valid);
    assert_eq!(allocations, Some(0));
}
