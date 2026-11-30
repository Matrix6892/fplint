#[derive(Clone, Copy)]
pub struct Config {
    pub base_ms: u64,
    pub max_ms: u64,
    pub jitter_ms: u32,
    pub max_attempts: u32,
    pub deadline_ms: u64,
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Decision {
    Stop,
    RetryAt(u64),
}
pub fn decide(now_ms: u64, attempts_used: u32, jitter_seed: u64, config: Config) -> Decision {
    if attempts_used >= config.max_attempts || now_ms >= config.deadline_ms {
        return Decision::Stop;
    }
    let exponent = attempts_used.saturating_sub(1);
    let delay = if config.base_ms == 0 {
        0
    } else if exponent >= 64 {
        u64::MAX
    } else {
        config.base_ms.saturating_mul(1u64 << exponent)
    };
    let jitter = jitter_seed % (u64::from(config.jitter_ms) + 1);
    Decision::RetryAt(
        now_ms
            .saturating_add(delay.saturating_add(jitter).min(config.max_ms))
            .min(config.deadline_ms),
    )
}
