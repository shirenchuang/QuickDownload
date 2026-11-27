use serde::{Deserialize, Serialize};

pub(crate) const MAX_DELAY_SECONDS: u64 = 60;
const DELAYS_SECONDS: [u64; 2] = [15, MAX_DELAY_SECONDS];

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Reason {
    Connection,
    Timeout,
    ServiceUnavailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Retry {
    pub attempt: usize,
    pub at: u64,
    pub reason: Reason,
}

impl Retry {
    pub fn next(previous: Option<Self>, reason: Reason, now: u64) -> Option<Self> {
        let used = previous.map_or(0, |retry| retry.attempt);
        let delay = *DELAYS_SECONDS.get(used)?;
        Some(Self {
            attempt: used + 1,
            at: now.saturating_add(delay),
            reason,
        })
    }
}
