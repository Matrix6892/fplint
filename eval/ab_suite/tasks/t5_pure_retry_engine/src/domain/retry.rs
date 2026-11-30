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
    todo!("schedule a retry")
}
