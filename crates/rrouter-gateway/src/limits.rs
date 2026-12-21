use std::time::Duration;

pub(crate) const MINUTE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    Rpm { limit: u32 },
    Tpm { limit: u32, used: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSnapshot {
    pub requests_used: u64,
    pub tokens_used: u64,
    pub reset_in: Duration,
}

impl WindowSnapshot {
    pub(crate) fn empty() -> Self {
        Self {
            requests_used: 0,
            tokens_used: 0,
            reset_in: MINUTE,
        }
    }
}
