//! The screen lock shared between the two computers: when one locks, so does
//! the other, and likewise for unlocking. So that one does not lock while the
//! other is in use, being in use is shared too. On each, a script (see
//! [`crate::linux::lock`]) reports the lock and obeys requests to change it;
//! this passes what one reports to the other.

use std::process::Command;
use std::str::FromStr;

use crate::bridge::{Bridge, Protocol, Side};
use crate::relay::Status;
use crate::stats::Counters;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Screen {
    Locked,
    #[default]
    Unlocked,
}

impl Screen {
    fn word(self) -> &'static str {
        match self {
            Self::Locked => "locked",
            Self::Unlocked => "unlocked",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct UnknownScreen;

impl FromStr for Screen {
    type Err = UnknownScreen;

    fn from_str(word: &str) -> Result<Self, Self::Err> {
        match word {
            "locked" => Ok(Self::Locked),
            "unlocked" => Ok(Self::Unlocked),
            _ => Err(UnknownScreen),
        }
    }
}

/// What a script says and is told when its computer is in use.
const AWAKE: &str = "awake";

/// What a script says, parsed.
#[derive(Debug, PartialEq, Eq)]
enum Report {
    /// How the screen was when the script started.
    Now(Screen),
    Changed(Screen),
    /// Someone is using the computer, or something is keeping it awake.
    /// Repeated for as long as that goes on.
    Awake,
}

impl FromStr for Report {
    type Err = UnknownScreen;

    fn from_str(line: &str) -> Result<Self, Self::Err> {
        if line == "awake" {
            return Ok(Self::Awake);
        }
        match line.split_once(' ') {
            Some(("now", screen)) => screen.parse().map(Self::Now),
            Some(("changed", screen)) => screen.parse().map(Self::Changed),
            _ => Err(UnknownScreen),
        }
    }
}

/// What each screen is believed to be. Obeying a request makes a screen report
/// a change, which matches what was believed when the request was made, so it
/// is not passed back.
#[derive(Default)]
struct Locks([Screen; 2]);

impl Protocol for Locks {
    fn pass_on(&mut self, side: Side, line: &str) -> Option<String> {
        match line.parse().ok()? {
            // A screen that is locked when sharing starts is left alone.
            Report::Now(screen) => {
                self.0[side.index()] = screen;
                None
            }
            Report::Changed(screen) => {
                self.0[side.index()] = screen;
                let other = &mut self.0[side.other().index()];
                if *other == screen {
                    return None;
                }
                *other = screen;
                Some(screen.word().to_owned())
            }
            Report::Awake => Some(AWAKE.to_owned()),
        }
    }

    fn size(message: &str) -> u64 {
        message.len() as u64
    }

    fn counted(message: &str) -> bool {
        message != AWAKE
    }
}

/// A shared screen lock. Dropping it stops sharing.
pub struct LockPipe(Bridge<Locks>);

impl LockPipe {
    pub fn start(here: Command, there: Command) -> Result<Self, String> {
        Bridge::start(here, there).map(Self)
    }

    pub fn status(&self) -> Status {
        self.0.status("screen lock")
    }

    /// `frames` counts the locks and unlocks passed across, not how often
    /// being in use was.
    pub fn counters(&self) -> Counters {
        self.0.counters()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(locks: &mut Locks, side: Side, line: &str) -> Option<String> {
        locks.pass_on(side, line)
    }

    #[test]
    fn locking_one_locks_the_other_once_and_its_report_stops() {
        let mut locks = Locks::default();
        assert_eq!(
            said(&mut locks, Side::Here, "changed locked").as_deref(),
            Some("locked")
        );
        // The other computer reports having been locked.
        assert_eq!(said(&mut locks, Side::There, "changed locked"), None);
    }

    #[test]
    fn unlocking_follows_the_same_way() {
        let mut locks = Locks::default();
        said(&mut locks, Side::There, "changed locked");
        assert_eq!(
            said(&mut locks, Side::There, "changed unlocked").as_deref(),
            Some("unlocked")
        );
        assert_eq!(said(&mut locks, Side::Here, "changed unlocked"), None);
    }

    #[test]
    fn locking_both_at_once_settles() {
        let mut locks = Locks::default();
        assert!(said(&mut locks, Side::Here, "changed locked").is_some());
        assert_eq!(said(&mut locks, Side::There, "changed locked"), None);
        assert_eq!(said(&mut locks, Side::Here, "changed locked"), None);
    }

    #[test]
    fn how_the_screens_were_at_the_start_is_left_alone() {
        let mut locks = Locks::default();
        assert_eq!(said(&mut locks, Side::Here, "now locked"), None);
        assert_eq!(said(&mut locks, Side::There, "now unlocked"), None);
        // Unlocking the locked one has nothing to pass on: the other is.
        assert_eq!(said(&mut locks, Side::Here, "changed unlocked"), None);
        assert_eq!(
            said(&mut locks, Side::There, "changed locked").as_deref(),
            Some("locked")
        );
    }

    #[test]
    fn being_in_use_on_either_side_is_passed_to_the_other() {
        let mut locks = Locks::default();
        assert_eq!(
            said(&mut locks, Side::Here, "awake").as_deref(),
            Some("awake")
        );
        assert_eq!(
            said(&mut locks, Side::There, "awake").as_deref(),
            Some("awake")
        );
        // Whatever the locks are doing makes no difference.
        said(&mut locks, Side::Here, "changed locked");
        assert_eq!(
            said(&mut locks, Side::There, "awake").as_deref(),
            Some("awake")
        );
    }

    #[test]
    fn only_locks_and_unlocks_are_counted_as_synced() {
        assert!(Locks::counted("locked"));
        assert!(Locks::counted("unlocked"));
        assert!(!Locks::counted("awake"));
    }

    #[test]
    fn nonsense_is_ignored() {
        let mut locks = Locks::default();
        for line in ["hello", "changed", "changed ajar", "now", "lock"] {
            assert_eq!(said(&mut locks, Side::Here, line), None);
        }
    }
}
