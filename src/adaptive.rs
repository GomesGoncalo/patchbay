//! Chooses the margin of an adaptive audio wire: grows it quickly when audio
//! was late or dropped, and shrinks it slowly while the link behaves.

use std::time::{Duration, Instant};

/// The least audio ever held back, so a small hiccup is still absorbed.
pub const FLOOR_MS: u32 = 10;
/// The most, past which more delay does not buy a smoother link.
pub const CEILING_MS: u32 = 300;
/// Where a wire starts, before it has learnt anything about its link.
pub const START_MS: u32 = 40;
/// The backlog an adaptive wire allows beyond its margin.
pub const BACKLOG_MS: u32 = 80;

/// A stall counts once, however many pieces of audio it makes late or drops.
const COOLDOWN: Duration = Duration::from_millis(250);
/// How long the link must behave before the margin gives some back.
const CALM: Duration = Duration::from_secs(10);
const SHRINK_MS: u32 = 5;
const MIN_GROWTH_MS: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Jitter {
    ms: u32,
    /// The last time the margin changed or audio was late.
    changed: Instant,
    last_glitch: Option<Instant>,
}

impl Jitter {
    pub fn new(now: Instant) -> Self {
        Self {
            ms: START_MS,
            changed: now,
            last_glitch: None,
        }
    }

    pub fn margin_ms(&self) -> u32 {
        self.ms
    }

    /// Audio was late or dropped. Whether that was the first sign of trouble
    /// or the same stall again, the link has not been calm just now.
    pub fn glitch(&mut self, now: Instant) {
        let same_stall = self
            .last_glitch
            .is_some_and(|then| now.saturating_duration_since(then) < COOLDOWN);
        if !same_stall {
            self.ms = (self.ms + self.ms / 2)
                .max(self.ms + MIN_GROWTH_MS)
                .min(CEILING_MS);
        }
        self.last_glitch = Some(now);
        self.changed = now;
    }

    /// Gives some margin back if the link has been calm for a while.
    pub fn calm(&mut self, now: Instant) {
        if now.saturating_duration_since(self.changed) >= CALM {
            self.ms = self.ms.saturating_sub(SHRINK_MS).max(FLOOR_MS);
            self.changed = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn starts_at_a_modest_margin() {
        assert_eq!(Jitter::new(Instant::now()).margin_ms(), START_MS);
    }

    #[test]
    fn a_glitch_grows_the_margin_by_half_or_ten() {
        let start = Instant::now();
        let mut jitter = Jitter::new(start);
        jitter.glitch(start);
        assert_eq!(jitter.margin_ms(), 60);
        jitter.glitch(at(start, 1_000));
        assert_eq!(jitter.margin_ms(), 90);
        let mut small = Jitter {
            ms: FLOOR_MS,
            ..jitter
        };
        small.glitch(at(start, 5_000));
        assert_eq!(small.margin_ms(), 20, "at least ten more");
    }

    #[test]
    fn one_stall_counts_once() {
        let start = Instant::now();
        let mut jitter = Jitter::new(start);
        for ms in (0..200).step_by(10) {
            jitter.glitch(at(start, ms));
        }
        assert_eq!(jitter.margin_ms(), 60);
    }

    #[test]
    fn the_margin_stops_at_the_ceiling() {
        let start = Instant::now();
        let mut jitter = Jitter::new(start);
        for second in 0..20 {
            jitter.glitch(at(start, second * 1_000));
        }
        assert_eq!(jitter.margin_ms(), CEILING_MS);
    }

    #[test]
    fn a_calm_link_gives_margin_back_slowly_down_to_the_floor() {
        let start = Instant::now();
        let mut jitter = Jitter::new(start);
        jitter.calm(at(start, 9_999));
        assert_eq!(jitter.margin_ms(), START_MS, "not calm for long enough");
        jitter.calm(at(start, 10_000));
        assert_eq!(jitter.margin_ms(), START_MS - SHRINK_MS);
        jitter.calm(at(start, 10_001));
        assert_eq!(
            jitter.margin_ms(),
            START_MS - SHRINK_MS,
            "one step at a time"
        );
        for step in 2..20 {
            jitter.calm(at(start, step * 10_000));
        }
        assert_eq!(jitter.margin_ms(), FLOOR_MS);
    }

    #[test]
    fn trouble_postpones_giving_margin_back() {
        let start = Instant::now();
        let mut jitter = Jitter::new(start);
        jitter.glitch(at(start, 9_000));
        jitter.calm(at(start, 10_000));
        assert_eq!(jitter.margin_ms(), 60);
        jitter.calm(at(start, 19_000));
        assert_eq!(jitter.margin_ms(), 55);
    }
}
