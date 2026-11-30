use crate::domain::retry::{Config, Decision};
pub fn execute(
    now: impl FnOnce() -> u64,
    schedule: impl FnMut(u64),
    attempts_used: u32,
    jitter_seed: u64,
    config: Config,
) -> Decision {
    let decision = crate::domain::retry::decide(now(), attempts_used, jitter_seed, config);
    if let Decision::RetryAt(t) = decision {
        let mut schedule = schedule;
        schedule(t)
    }
    decision
}
