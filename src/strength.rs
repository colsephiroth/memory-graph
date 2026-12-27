//! How strong a memory is, and which tier that puts it in.
//!
//! Every counted use adds `age^-decay`, with age in days. So each use matters
//! most when it is fresh, and many uses last longer than one. This is the
//! base-level activation from ACT-R without its logarithm, which would not
//! change the order. Strength is worked out when it is needed and never stored,
//! so fading needs no background job.

use crate::model::Use;
use crate::time::{DAY, Millis};

#[derive(Clone, Copy, Debug)]
pub struct Policy {
    /// How fast a use loses its weight. Higher fades faster.
    pub decay: f64,
    /// At or above this strength a memory is hot.
    pub hot: f64,
    /// Below this strength a memory is cold.
    pub cold: f64,
    /// The most memories that can be hot at once, pinned ones included.
    pub hot_limit: usize,
}

impl Policy {
    /// Sets the tier limits by example: how many days a memory that was only
    /// saved, never opened, stays hot and then warm.
    pub fn new(decay: f64, hot_days: f64, warm_days: f64, hot_limit: usize) -> Self {
        Self {
            decay,
            hot: hot_days.powf(-decay),
            cold: warm_days.powf(-decay),
            hot_limit,
        }
    }

    pub fn strength(&self, uses: &[Use], now: Millis) -> f64 {
        uses.iter()
            .map(|u| {
                // A use counts in full for its first day, which also covers a
                // clock that was set back.
                let days = (now - u.at) as f64 / DAY as f64;
                days.max(1.0).powf(-self.decay)
            })
            .sum()
    }
}

/// A decay of 1 did well in `examples/choose_decay.rs`, and clearly better than
/// the 0.5 that is usual for ACT-R. The other numbers are judgement.
impl Default for Policy {
    fn default() -> Self {
        Self::new(1.0, 3.0, 45.0, 40)
    }
}
