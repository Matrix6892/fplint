use t6_numeric_packet::*;
fn frame(delta: i32, div: u16) -> Vec<u8> {
    [&[0, 6][..], &delta.to_be_bytes(), &div.to_be_bytes()].concat()
}
#[test]
fn arithmetic() {
    for (d, s, b, r, result) in [
        (i32::MIN, 1, 0, true, Err(Error::SignedOverflow)),
        (1, 1, u32::MAX, false, Err(Error::UnsignedOverflow)),
        (-2, 1, 1, false, Err(Error::OutOfRange)),
        (0, 0, 4, true, Err(Error::ZeroDivisor)),
        (-5, 2, 4, false, Ok(2)),
        (-5, 2, 4, true, Ok(6)),
        (65535, 65535, 0, false, Ok(1)),
        (i32::MIN, 1, 1 << 31, false, Ok(0)),
    ] {
        assert_eq!(decode(&frame(d, s), b, r), result)
    }
}
#[test]
fn framing() {
    let valid = frame(8, 3);
    for n in 0..valid.len() {
        assert_eq!(decode(&valid[..n], 9, false), Err(Error::Truncated))
    }
    assert_eq!(decode(&[0, 0], 0, false), Err(Error::Length));
    let mut extra = valid;
    extra.push(1);
    assert_eq!(decode(&extra, 0, false), Err(Error::Length));
}
#[test]
fn fuzz() {
    let mut state = 41u32;
    let mut next = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        state
    };
    for i in 0..500 {
        let base = next();
        let reverse = i % 3 == 0;
        let d = i32::from_be_bytes(next().to_be_bytes());
        let s = next() as u16;
        let (bytes, expected) = if i % 2 == 0 {
            let q = if s == 0 {
                None
            } else {
                Some(i64::from(d) / (if reverse { -i64::from(s) } else { i64::from(s) }))
            };
            let result = match q {
                None => Err(Error::ZeroDivisor),
                Some(v) if v > i64::from(i32::MAX) => Err(Error::SignedOverflow),
                Some(v) => {
                    let sum = i64::from(base) + v;
                    u32::try_from(sum).map_err(|_| {
                        if sum < 0 {
                            Error::OutOfRange
                        } else {
                            Error::UnsignedOverflow
                        }
                    })
                }
            };
            (frame(d, s), result)
        } else {
            let bytes: Vec<u8> = (0..next() % 33).map(|_| next().to_be_bytes()[0]).collect();
            let result = if bytes.len() < 2
                || usize::from(u16::from_be_bytes([bytes[0], bytes[1]])) > bytes.len() - 2
            {
                Err(Error::Truncated)
            } else {
                Err(Error::Length)
            };
            (bytes, result)
        };
        assert_eq!(decode(&bytes, base, reverse), expected, "case {i}");
    }
}
