//! Named setups, each a config file in one directory.

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::{fmt, fs, io};

use thiserror::Error;

use crate::config::{Config, ConfigError};

const EXTENSION: &str = "json";
const MAX_LENGTH: usize = 60;

/// A name that is also safe to use as a file name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PresetName(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("a preset name needs 1 to {MAX_LENGTH} characters, no '/', and cannot start with '.'")]
pub struct BadPresetName;

impl FromStr for PresetName {
    type Err = BadPresetName;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let name = raw.trim();
        let fits = (1..=MAX_LENGTH).contains(&name.chars().count());
        if !fits || name.starts_with('.') || name.chars().any(|c| c == '/' || c.is_control()) {
            return Err(BadPresetName);
        }
        Ok(Self(name.to_owned()))
    }
}

impl fmt::Display for PresetName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The directory holding the presets.
#[derive(Debug, Clone)]
pub struct Presets {
    dir: PathBuf,
}

impl Presets {
    /// Presets live in a `presets` directory next to the config file.
    pub fn beside(config_file: &Path) -> Self {
        Self {
            dir: config_file.with_file_name("presets"),
        }
    }

    fn path(&self, name: &PresetName) -> PathBuf {
        self.dir.join(format!("{name}.{EXTENSION}"))
    }

    /// Sorted by name. No directory yet means no presets.
    pub fn list(&self) -> io::Result<Vec<PresetName>> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut names = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == EXTENSION)
                && let Some(Ok(name)) = path.file_stem().and_then(|s| s.to_str()).map(str::parse)
            {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    pub fn save(&self, name: &PresetName, config: &Config) -> Result<(), ConfigError> {
        config.save(&self.path(name))
    }

    pub fn load(&self, name: &PresetName) -> Result<Config, ConfigError> {
        // `Config::load` treats a missing file as empty, which here would
        // silently remove every wire.
        let json = fs::read_to_string(self.path(name))?;
        Config::from_json(&json)
    }

    pub fn delete(&self, name: &PresetName) -> io::Result<()> {
        fs::remove_file(self.path(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(raw: &str) -> PresetName {
        raw.parse().unwrap()
    }

    #[test]
    fn names_may_have_spaces_but_not_paths() {
        assert_eq!(name("  STB debugging ").to_string(), "STB debugging");
        for bad in ["", "   ", "a/b", "..", ".hidden", "a\nb", &"x".repeat(61)] {
            assert_eq!(bad.parse::<PresetName>(), Err(BadPresetName), "{bad:?}");
        }
    }

    #[test]
    fn presets_can_be_saved_listed_loaded_and_deleted() {
        let dir = std::env::temp_dir().join(format!("lanaudio-presets-{}", std::process::id()));
        let presets = Presets::beside(&dir.join("config.json"));
        assert_eq!(presets.list().unwrap(), []);
        let config = Config {
            host: Some("laptop".parse().unwrap()),
            ..Config::default()
        };
        presets.save(&name("b"), &config).unwrap();
        presets.save(&name("a.v2"), &Config::default()).unwrap();
        assert_eq!(presets.list().unwrap(), [name("a.v2"), name("b")]);
        assert_eq!(presets.load(&name("b")).unwrap(), config);
        presets.delete(&name("b")).unwrap();
        assert_eq!(presets.list().unwrap(), [name("a.v2")]);
        assert!(presets.load(&name("b")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
