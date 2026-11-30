use std::time::{Duration, SystemTime};
pub fn expiry(sent: SystemTime, ttl: Duration) -> Option<SystemTime> {
    sent.checked_add(ttl)
}
