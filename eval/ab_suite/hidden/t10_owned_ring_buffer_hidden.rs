use std::{cell::Cell, collections::VecDeque};
use t10_owned_ring_buffer::Ring;

#[test]
fn zero_and_single_capacity() {
    let mut zero = Ring::<String, 0>::new();
    let value = String::from("value");
    let ptr = value.as_ptr();
    assert_eq!(zero.push(value).unwrap_err().as_ptr(), ptr);
    assert!(zero.is_empty());
    assert_eq!(zero.pop(), None);

    let mut one = Ring::<_, 1>::default();
    for item in 0..9 {
        assert_eq!(one.push(item), Ok(()));
        assert_eq!(one.push(-1), Err(-1));
        assert_eq!(one.len(), 1);
        assert_eq!(one.pop(), Some(item));
        assert!(one.is_empty());
    }
}

#[test]
fn wrap_and_rejection_against_fifo_model() {
    let mut ring = Ring::<_, 5>::new();
    let mut model = VecDeque::new();
    for item in 0..200 {
        if item % 7 < 4 {
            let result = ring.push(item);
            if model.len() == 5 {
                assert_eq!(result, Err(item));
            } else {
                assert_eq!(result, Ok(()));
                model.push_back(item);
            }
        } else {
            assert_eq!(ring.pop(), model.pop_front());
        }
        assert_eq!(ring.len(), model.len());
    }
    for item in model {
        assert_eq!(ring.pop(), Some(item));
    }
    assert_eq!(ring.pop(), None);
}

#[test]
fn owns_each_item_exactly_once() {
    struct Item<'a>(&'a Cell<u8>);
    impl Drop for Item<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    let count = Cell::new(0);
    let mut ring = Ring::<_, 2>::new();
    assert!(ring.push(Item(&count)).is_ok());
    assert!(ring.push(Item(&count)).is_ok());
    let returned = ring.push(Item(&count));
    assert!(returned.is_err());
    assert_eq!(count.get(), 0);
    drop(returned);
    drop(ring.pop());
    assert_eq!(count.get(), 2);
    drop(ring);
    assert_eq!(count.get(), 3);
}
