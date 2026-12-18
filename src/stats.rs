//! How much is going through each wire.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use crate::pipeline::{Kind, Route};

/// Running totals kept by a wire since it started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    /// Bytes carried. For serial wires, those the device sent.
    pub bytes: u64,
    /// Video frames encoded.
    pub frames: u64,
    /// Audio waiting to be played, which is delay the wire is adding.
    pub queued_ms: u64,
    /// Audio thrown away to stop delay from building up.
    pub dropped_ms: u64,
    /// Audio held back before playing resumes after running dry: the buffer
    /// parameter in use now, which an adaptive wire changes as it learns.
    pub margin_ms: u32,
    /// Audio allowed to queue behind the delay and margin before it is dropped.
    pub backlog_ms: u32,
    /// Times playback ran dry because audio came late.
    pub underruns: u64,
    /// Whether the wire chooses its own margin.
    pub adaptive: bool,
}

/// What a wire is doing now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rates {
    pub bits_per_second: f64,
    pub frames_per_second: f64,
    /// Audio was thrown away just now: the network is not keeping up.
    pub dropping: bool,
    pub totals: Counters,
    pub uptime: Duration,
}

/// Long enough to smooth over bursts, short enough to feel live.
const INTERVAL: Duration = Duration::from_secs(1);

/// How many one-second readings of speed are kept, so a minute.
const HISTORY: usize = 60;

struct Track {
    started: Instant,
    since: Instant,
    then: Counters,
    rates: Option<Rates>,
    /// Bits per second at each reading, oldest first.
    history: VecDeque<f64>,
}

impl Track {
    fn new(now: Instant, totals: Counters) -> Self {
        Self {
            started: now,
            since: now,
            then: totals,
            rates: None,
            history: VecDeque::with_capacity(HISTORY),
        }
    }
}

/// Turns successive totals into rates.
#[derive(Default)]
pub struct Meter(HashMap<Route, Track>);

impl Meter {
    /// Takes in the latest totals of every running wire.
    pub fn update(&mut self, now: Instant, wires: &[(Route, Counters)]) {
        self.0
            .retain(|route, _| wires.iter().any(|(r, _)| r == route));
        for (route, totals) in wires {
            let track = self
                .0
                .entry(route.clone())
                .or_insert_with(|| Track::new(now, *totals));
            // Totals going backwards mean the wire was restarted.
            if totals.bytes < track.then.bytes || totals.frames < track.then.frames {
                *track = Track::new(now, *totals);
                continue;
            }
            let elapsed = now.saturating_duration_since(track.since);
            if elapsed < INTERVAL {
                continue;
            }
            let per_second = |now: u64, then: u64| (now - then) as f64 / elapsed.as_secs_f64();
            let bits_per_second = 8.0 * per_second(totals.bytes, track.then.bytes);
            if track.history.len() == HISTORY {
                track.history.pop_front();
            }
            track.history.push_back(bits_per_second);
            track.rates = Some(Rates {
                bits_per_second,
                frames_per_second: per_second(totals.frames, track.then.frames),
                dropping: totals.dropped_ms > track.then.dropped_ms,
                totals: *totals,
                uptime: now.saturating_duration_since(track.started),
            });
            track.since = now;
            track.then = *totals;
        }
    }

    /// `None` until a wire has been watched for a moment.
    pub fn rates(&self, route: &Route) -> Option<Rates> {
        self.0.get(route)?.rates
    }

    /// The speed over the last minute, oldest first. Empty until a wire has
    /// been watched for a moment, and again after it restarts.
    pub fn history(&self, route: &Route) -> Vec<f64> {
        self.0
            .get(route)
            .map_or_else(Vec::new, |track| track.history.iter().copied().collect())
    }
}

/// Speeds drawn as a row of bars, each as tall as it is compared with the
/// fastest. A stall shows as a dip, and a wire carrying nothing as a flat line.
pub fn sparkline(speeds: &[f64]) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let fastest = speeds.iter().copied().fold(0.0, f64::max);
    speeds
        .iter()
        .map(|&speed| {
            let level = if fastest > 0.0 { speed / fastest } else { 0.0 };
            BARS[(level * (BARS.len() - 1) as f64).round() as usize]
        })
        .collect()
}

fn speed(bits_per_second: f64) -> String {
    if bits_per_second >= 1e6 {
        format!("{:.1} Mbit/s", bits_per_second / 1e6)
    } else {
        format!("{:.0} kbit/s", bits_per_second / 1e3)
    }
}

fn amount(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= 1e9 {
        format!("{:.1} GB", bytes / 1e9)
    } else if bytes >= 1e6 {
        format!("{:.1} MB", bytes / 1e6)
    } else {
        format!("{:.1} kB", bytes / 1e3)
    }
}

fn duration(time: Duration) -> String {
    let seconds = time.as_secs();
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s:02}s"),
        (h, m, _) => format!("{h}h {m:02}m"),
    }
}

/// A few words to put on the wire itself.
pub fn short(route: &Route, rates: &Rates) -> String {
    if matches!(route, Route::ShareClipboard) {
        // For the clipboard, frames counts the things copied across.
        format!("{} copied", rates.totals.frames)
    } else if matches!(route, Route::ShareLock) {
        // For the lock, frames counts the locks and unlocks passed across.
        format!("{} synced", rates.totals.frames)
    } else if route.kind() == Kind::Video {
        format!(
            "{} · {:.0} fps",
            speed(rates.bits_per_second),
            rates.frames_per_second
        )
    } else if rates.dropping {
        format!("{} · dropping", speed(rates.bits_per_second))
    } else {
        speed(rates.bits_per_second)
    }
}

/// Everything known, for the selected wire.
pub fn long(route: &Route, rates: &Rates) -> String {
    let speed = speed(rates.bits_per_second);
    let total = amount(rates.totals.bytes);
    let up = duration(rates.uptime);
    if matches!(route, Route::ShareClipboard) {
        format!("{} copied · {total} · up {up}", rates.totals.frames)
    } else if matches!(route, Route::ShareLock) {
        format!("{} synced · up {up}", rates.totals.frames)
    } else if route.kind() == Kind::Video {
        format!(
            "{speed} · {:.0} fps · {total} carried · up {up}",
            rates.frames_per_second
        )
    } else if route.kind() == Kind::Serial {
        format!("{speed} · {total} from the device · up {up}")
    } else {
        let totals = &rates.totals;
        format!(
            "{speed} · {} ms buffered · {:.1} s dropped · {} ran dry · up {up}\n\
             Buffer in use: {} ms margin + {} ms backlog ({})",
            totals.queued_ms,
            totals.dropped_ms as f64 / 1000.0,
            totals.underruns,
            totals.margin_ms,
            totals.backlog_ms,
            if totals.adaptive { "adaptive" } else { "fixed" },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video() -> Route {
        Route::SendVideo {
            source: "/dev/video0".parse().unwrap(),
            target: crate::domain::VideoTarget::Window,
        }
    }

    fn totals(bytes: u64, frames: u64) -> Counters {
        Counters {
            bytes,
            frames,
            ..Counters::default()
        }
    }

    #[test]
    fn rates_come_from_the_change_over_time() {
        let mut meter = Meter::default();
        let start = Instant::now();
        meter.update(start, &[(video(), totals(0, 0))]);
        meter.update(
            start + Duration::from_millis(500),
            &[(video(), totals(9, 9))],
        );
        assert_eq!(meter.rates(&video()), None, "too soon to say");
        meter.update(
            start + Duration::from_secs(2),
            &[(video(), totals(1_000_000, 60))],
        );
        let rates = meter.rates(&video()).unwrap();
        assert_eq!(short(&video(), &rates), "4.0 Mbit/s · 30 fps");
        assert_eq!(
            long(&video(), &rates),
            "4.0 Mbit/s · 30 fps · 1.0 MB carried · up 2s"
        );
    }

    #[test]
    fn a_restarted_or_removed_wire_starts_over() {
        let mut meter = Meter::default();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        meter.update(at(0), &[(video(), totals(0, 0))]);
        meter.update(at(1), &[(video(), totals(500, 5))]);
        assert!(meter.rates(&video()).is_some());
        meter.update(at(2), &[(video(), totals(10, 1))]);
        assert_eq!(meter.rates(&video()), None);
        meter.update(at(3), &[]);
        assert_eq!(meter.rates(&video()), None);
    }

    #[test]
    fn the_last_minute_of_speeds_is_kept() {
        let mut meter = Meter::default();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        meter.update(at(0), &[(video(), totals(0, 0))]);
        assert!(meter.history(&video()).is_empty());
        for second in 1..=70 {
            meter.update(at(second), &[(video(), totals(second * 125, second))]);
        }
        let history = meter.history(&video());
        assert_eq!(history.len(), 60);
        assert!(history.iter().all(|&bits| bits == 1000.0));
        meter.update(at(71), &[(video(), totals(0, 0))]);
        assert!(meter.history(&video()).is_empty(), "a restart starts over");
    }

    #[test]
    fn bars_are_as_tall_as_the_speed_compared_with_the_fastest() {
        assert_eq!(sparkline(&[]), "");
        assert_eq!(sparkline(&[0.0, 0.0]), "▁▁");
        assert_eq!(sparkline(&[0.0, 50.0, 100.0]), "▁▅█");
        assert_eq!(sparkline(&[100.0, 0.0, 100.0]), "█▁█");
    }

    #[test]
    fn audio_says_when_it_is_dropping() {
        let route = Route::SendInput {
            input: "mic".parse().unwrap(),
        };
        let rates = Rates {
            bits_per_second: 1_536_000.0,
            frames_per_second: 0.0,
            dropping: false,
            totals: Counters {
                queued_ms: 20,
                dropped_ms: 1500,
                margin_ms: 40,
                backlog_ms: 80,
                underruns: 2,
                adaptive: true,
                ..Counters::default()
            },
            uptime: Duration::from_secs(3723),
        };
        assert_eq!(short(&route, &rates), "1.5 Mbit/s");
        let struggling = Rates {
            dropping: true,
            ..rates
        };
        assert_eq!(short(&route, &struggling), "1.5 Mbit/s · dropping");
        assert_eq!(
            long(&route, &rates),
            "1.5 Mbit/s · 20 ms buffered · 1.5 s dropped · 2 ran dry · up 1h 02m\n\
             Buffer in use: 40 ms margin + 80 ms backlog (adaptive)"
        );
    }
}
