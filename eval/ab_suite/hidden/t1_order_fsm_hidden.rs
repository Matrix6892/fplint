use t1_order_fsm::{Error, Order, State};
use State::*;
fn step(order: &mut Order, op: usize) -> Result<(), Error> {
    match op {
        0 => order.reserve(),
        1 => order.pay(),
        2 => order.fulfill(),
        _ => order.cancel(),
    }
}
fn oracle(s: State, op: usize) -> Result<State, Error> {
    match (s, op) {
        (Draft, 0) => Ok(Reserved),
        (Reserved, 1) => Ok(Paid),
        (Paid, 2) => Ok(Fulfilled),
        (Draft | Reserved | Paid | Cancelled, 3) => Ok(Cancelled),
        _ => Err(Error::InvalidTransition),
    }
}
fn check(o: &mut Order, s: &mut State, op: usize, initial: u32, qty: u32) {
    let expected = oracle(*s, op);
    assert_eq!(step(o, op), expected.map(|_| ()));
    if let Ok(next) = expected {
        *s = next
    }
    assert_eq!(o.state(), *s);
    assert_eq!(
        o.available(),
        if matches!(s, Draft | Cancelled) {
            initial
        } else {
            initial - qty
        }
    );
}
#[test]
fn matrix() {
    for path in [&[][..], &[0], &[0, 1], &[0, 1, 2], &[3]] {
        for op in 0..4 {
            let mut o = Order::new(10, 3).unwrap();
            let mut s = Draft;
            for &p in path {
                check(&mut o, &mut s, p, 10, 3)
            }
            check(&mut o, &mut s, op, 10, 3)
        }
    }
}
#[test]
fn boundaries() {
    assert!(matches!(Order::new(0, 0), Err(Error::ZeroQuantity)));
    let mut o = Order::new(1, 2).unwrap();
    assert_eq!(o.reserve(), Err(Error::InsufficientStock));
    assert_eq!((o.available(), o.state()), (1, Draft));
}
#[test]
fn no_double_refund() {
    let mut o = Order::new(u32::MAX, 3).unwrap();
    o.reserve().unwrap();
    o.pay().unwrap();
    for _ in 0..4 {
        o.cancel().unwrap();
        assert_eq!(o.available(), u32::MAX)
    }
}
#[test]
fn conservation() {
    let mut r = 8971u32;
    for i in 1..=200 {
        let mut o = Order::new(i, i).unwrap();
        let mut s = Draft;
        for _ in 0..24 {
            r = r.wrapping_mul(1664525).wrapping_add(1013904223);
            check(&mut o, &mut s, (r >> 30) as usize, i, i)
        }
    }
}
