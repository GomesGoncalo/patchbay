//! How the user likes devices listed: their own names for them, the ones they
//! never want to see, and the groups they keep collapsed. Kept apart from
//! setups, so loading one leaves these alone.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PrefsError {
    #[error("cannot use the device names file: {0}")]
    Io(#[from] io::Error),
    #[error("the device names file is not valid: {0}")]
    Format(#[from] serde_json::Error),
}

/// Identifies a device from one run to the next.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DeviceId(pub String);

/// Identifies a group of devices in one of the columns.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SectionId(pub String);

const LONGEST: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("a name needs between 1 and {LONGEST} characters, all on one line")]
pub struct BadName;

/// A name the user gave a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Nickname(String);

impl Nickname {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Nickname {
    type Err = BadName;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let name = raw.trim();
        let fits = (1..=LONGEST).contains(&name.chars().count());
        if fits && !name.chars().any(char::is_control) {
            Ok(Self(name.to_owned()))
        } else {
            Err(BadName)
        }
    }
}

impl TryFrom<String> for Nickname {
    type Error = BadName;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        raw.parse()
    }
}

impl From<Nickname> for String {
    fn from(name: Nickname) -> Self {
        name.0
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DevicePrefs {
    names: BTreeMap<DeviceId, Nickname>,
    hidden: BTreeSet<DeviceId>,
    collapsed: BTreeSet<SectionId>,
}

impl DevicePrefs {
    pub fn name(&self, id: &DeviceId) -> Option<&Nickname> {
        self.names.get(id)
    }

    /// `None` goes back to the device's own name.
    pub fn rename(&mut self, id: DeviceId, name: Option<Nickname>) {
        match name {
            Some(name) => self.names.insert(id, name),
            None => self.names.remove(&id),
        };
    }

    pub fn is_hidden(&self, id: &DeviceId) -> bool {
        self.hidden.contains(id)
    }

    pub fn set_hidden(&mut self, id: DeviceId, hidden: bool) {
        if hidden {
            self.hidden.insert(id);
        } else {
            self.hidden.remove(&id);
        }
    }

    pub fn is_collapsed(&self, id: &SectionId) -> bool {
        self.collapsed.contains(id)
    }

    pub fn set_collapsed(&mut self, id: SectionId, collapsed: bool) {
        if collapsed {
            self.collapsed.insert(id);
        } else {
            self.collapsed.remove(&id);
        }
    }

    /// A missing file means nothing has been renamed or hidden yet.
    pub fn load(path: &Path) -> Result<Self, PrefsError> {
        match fs::read_to_string(path) {
            Ok(json) => Ok(serde_json::from_str(&json)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), PrefsError> {
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }
        let temporary = path.with_extension("json.part");
        fs::write(&temporary, serde_json::to_string_pretty(self)?)?;
        fs::rename(temporary, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> DeviceId {
        DeviceId(text.into())
    }

    #[test]
    fn names_are_trimmed_and_must_say_something() {
        assert_eq!("  STB ".parse::<Nickname>().unwrap().as_str(), "STB");
        assert!("   ".parse::<Nickname>().is_err());
        assert!("two\nlines".parse::<Nickname>().is_err());
        assert!("x".repeat(LONGEST + 1).parse::<Nickname>().is_err());
        assert!("é".repeat(LONGEST).parse::<Nickname>().is_ok());
    }

    #[test]
    fn survives_being_saved_and_loaded() {
        let directory = std::env::temp_dir().join(format!("patchbay-prefs-{}", std::process::id()));
        let path = directory.join("devices.json");
        assert_eq!(DevicePrefs::load(&path).unwrap(), DevicePrefs::default());
        let mut prefs = DevicePrefs::default();
        prefs.rename(id("a"), Some("Desk mic".parse().unwrap()));
        prefs.set_hidden(id("b"), true);
        prefs.set_collapsed(SectionId("c".into()), true);
        prefs.save(&path).unwrap();
        assert_eq!(DevicePrefs::load(&path).unwrap(), prefs);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_bad_name_in_the_file_is_an_error() {
        assert!(serde_json::from_str::<DevicePrefs>(r#"{"names":{"a":""}}"#).is_err());
    }

    #[test]
    fn renaming_and_hiding_can_be_undone() {
        let mut prefs = DevicePrefs::default();
        prefs.rename(id("a"), Some("A".parse().unwrap()));
        prefs.set_hidden(id("a"), true);
        prefs.rename(id("a"), None);
        prefs.set_hidden(id("a"), false);
        assert_eq!(prefs, DevicePrefs::default());
    }
}
