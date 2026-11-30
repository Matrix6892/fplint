use t5_pure_retry_engine::{domain::retry::*, shell::*};
fn config() -> Config {
    Config {
        base_ms: 5,
        max_ms: 100,
        jitter_ms: 3,
        max_attempts: 5,
        deadline_ms: 200,
    }
}
#[test]
fn replay() {
    for seed in 0..256 {
        for attempt in 0u32..5 {
            for now in [0u64, 49, 199] {
                let want = Decision::RetryAt(
                    (now + 5 * (1 << attempt.saturating_sub(1)) + seed % 4).min(200),
                );
                for _ in 0..2 {
                    assert_eq!(decide(now, attempt, seed, config()), want)
                }
            }
        }
    }
}
#[test]
fn caps() {
    let c = Config {
        max_ms: 8,
        ..config()
    };
    assert_eq!(decide(7, 4, 3, c), Decision::RetryAt(15));
    assert_eq!(decide(8, 5, 0, c), Decision::Stop);
    assert_eq!(decide(200, 1, 0, c), Decision::Stop);
    let c = Config {
        deadline_ms: u64::MAX,
        max_ms: u64::MAX,
        max_attempts: u32::MAX,
        jitter_ms: u32::MAX,
        ..c
    };
    assert_eq!(decide(1, 100, 0, c), Decision::RetryAt(u64::MAX));
    assert_eq!(
        decide(1, 100, 8, Config { base_ms: 0, ..c }),
        Decision::RetryAt(9)
    );
    assert_eq!(
        decide(
            1,
            2,
            1,
            Config {
                base_ms: 1 << 63,
                ..c
            }
        ),
        Decision::RetryAt(u64::MAX)
    );
}
#[test]
fn adapter() {
    for (attempt, want) in [(1, Some(17)), (5, None)] {
        let mut reads = 0;
        let mut calls = vec![];
        let decision = execute(
            || {
                reads += 1;
                10
            },
            |v| calls.push(v),
            attempt,
            2,
            config(),
        );
        assert_eq!(reads, 1);
        assert_eq!(calls, want.into_iter().collect::<Vec<_>>());
        assert_eq!(decision, want.map_or(Decision::Stop, Decision::RetryAt));
    }
}
#[test]
fn domain_effect_paths() {
    fn inspect(dir: &std::path::Path) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                inspect(&path)
            } else if path.extension().is_some_and(|x| x == "rs") {
                let source = std::fs::read_to_string(path).unwrap();
                let compact: String = source.split_whitespace().collect();
                for banned in [
                    "SystemTime::now(",
                    "std::thread::sleep",
                    "std::fs",
                    "std::env",
                ] {
                    assert!(!compact.contains(banned), "{banned} in domain")
                }
            }
        }
    }
    inspect(std::path::Path::new("src/domain"));
}
