//! One clipboard shared between the two computers. On each, a script (see
//! [`crate::linux::clipboard`]) watches the clipboard and sets it; this passes
//! what one sees to the other.

use std::process::Command;

use crate::bridge::{Bridge, Protocol, Side};
use crate::relay::Status;
use crate::stats::Counters;

/// Setting a clipboard makes it report a change. Remembering what each side was
/// just given keeps that from being sent back, forever.
#[derive(Default)]
struct Echoes([Vec<String>; 2]);

/// More than could be on its way at once.
const REMEMBERED: usize = 8;

impl Echoes {
    fn expect(&mut self, side: Side, text: &str) {
        let expected = &mut self.0[side.index()];
        expected.push(text.to_owned());
        if expected.len() > REMEMBERED {
            expected.remove(0);
        }
    }

    /// What to give the other side, if a line from `side` is news.
    fn heard<'a>(&mut self, side: Side, line: &'a str) -> Option<&'a str> {
        let (kind, text) = line.split_once(' ')?;
        match kind {
            // What was there before sharing started stays where it is.
            "now" => {
                self.expect(side, text);
                None
            }
            "copy" => {
                let expected = &mut self.0[side.index()];
                if let Some(position) = expected.iter().position(|e| e == text) {
                    expected.remove(position);
                    None
                } else {
                    self.expect(side.other(), text);
                    Some(text)
                }
            }
            _ => None,
        }
    }
}

impl Protocol for Echoes {
    fn pass_on(&mut self, side: Side, line: &str) -> Option<String> {
        self.heard(side, line).map(str::to_owned)
    }

    /// The text, which is sent as base64.
    fn size(message: &str) -> u64 {
        (message.len() / 4 * 3) as u64
    }
}

/// A shared clipboard. Dropping it stops sharing.
pub struct ClipboardPipe(Bridge<Echoes>);

impl ClipboardPipe {
    pub fn start(here: Command, there: Command) -> Result<Self, String> {
        Bridge::start(here, there).map(Self)
    }

    pub fn status(&self) -> Status {
        self.0.status("clipboard")
    }

    /// `frames` counts the things copied across.
    pub fn counters(&self) -> Counters {
        self.0.counters()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_crosses_once_and_its_echo_stops() {
        let mut echoes = Echoes::default();
        assert_eq!(echoes.heard(Side::Here, "copy aGk="), Some("aGk="));
        // The other side reports what it was just given.
        assert_eq!(echoes.heard(Side::There, "copy aGk="), None);
        // Copying the same thing there later is news again.
        assert_eq!(echoes.heard(Side::There, "copy aGk="), Some("aGk="));
    }

    #[test]
    fn what_was_already_there_is_not_sent() {
        let mut echoes = Echoes::default();
        assert_eq!(echoes.heard(Side::Here, "now b2xk"), None);
        // The watcher reports the current contents as soon as it starts.
        assert_eq!(echoes.heard(Side::Here, "copy b2xk"), None);
    }

    #[test]
    fn copying_on_both_sides_at_once_settles() {
        let mut echoes = Echoes::default();
        assert!(echoes.heard(Side::Here, "copy YQ==").is_some());
        assert!(echoes.heard(Side::There, "copy Yg==").is_some());
        assert_eq!(echoes.heard(Side::There, "copy YQ=="), None);
        assert_eq!(echoes.heard(Side::Here, "copy Yg=="), None);
    }

    #[test]
    fn nonsense_is_ignored() {
        let mut echoes = Echoes::default();
        assert_eq!(echoes.heard(Side::Here, "hello"), None);
        assert_eq!(echoes.heard(Side::Here, "paste x"), None);
    }
}
