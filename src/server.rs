//! Talking to an audio server through `pactl`: listing devices and creating the
//! virtual ones.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use thiserror::Error;

use crate::devices::{self, AudioInput, AudioOutput, DeviceListError, OWN_PREFIX};
use crate::domain::{ParseError, SinkName, SourceName};
use crate::process::output_within;

/// Which audio server to talk to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioServer {
    /// This computer's.
    Local,
    /// One reachable through a Unix socket, such as one forwarded over SSH.
    Socket(PathBuf),
}

impl AudioServer {
    /// The server string understood by PulseAudio clients.
    pub fn address(&self) -> Option<String> {
        match self {
            Self::Local => None,
            Self::Socket(path) => Some(format!("unix:{}", path.display())),
        }
    }
}

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("cannot run pactl: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("pactl failed: {0}")]
    Failed(String),
    #[error(transparent)]
    DeviceList(#[from] DeviceListError),
    #[error("pactl returned {0:?} where a module number was expected")]
    BadModuleId(String),
    #[error(transparent)]
    Name(#[from] ParseError),
}

const PACTL_LIMIT: Duration = Duration::from_secs(8);

/// The one thing needed from `pactl`, so tests can fake it.
pub trait Pactl {
    fn run(&self, args: &[&str]) -> Result<String, ServerError>;
}

impl Pactl for AudioServer {
    fn run(&self, args: &[&str]) -> Result<String, ServerError> {
        let mut command = Command::new("pactl");
        if let Some(address) = self.address() {
            command.arg(format!("--server={address}"));
        }
        command.args(args).env("LC_ALL", "C.UTF-8");
        let output = output_within(&mut command, PACTL_LIMIT)?;
        if !output.status.success() {
            let message = String::from_utf8_lossy(&output.stderr);
            return Err(ServerError::Failed(message.trim().to_owned()));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

pub fn list_inputs(pactl: &impl Pactl) -> Result<Vec<AudioInput>, ServerError> {
    Ok(devices::parse_inputs(
        &pactl.run(&["-f", "json", "list", "sources"])?,
    )?)
}

pub fn list_outputs(pactl: &impl Pactl) -> Result<Vec<AudioOutput>, ServerError> {
    Ok(devices::parse_outputs(
        &pactl.run(&["-f", "json", "list", "sinks"])?,
    )?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleId(u32);

fn load_module(pactl: &impl Pactl, args: &[&str]) -> Result<ModuleId, ServerError> {
    let mut full = vec!["load-module"];
    full.extend(args);
    let output = pactl.run(&full)?;
    output
        .trim()
        .parse()
        .map(ModuleId)
        .map_err(|_| ServerError::BadModuleId(output.trim().to_owned()))
}

fn unload_module(pactl: &impl Pactl, id: ModuleId) -> Result<(), ServerError> {
    pactl.run(&["unload-module", &id.0.to_string()])?;
    Ok(())
}

/// Identifies one connection, so its devices can be told apart and cleaned up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionId(pub u32);

impl SessionId {
    /// Every device and process of this session carries this in its name.
    pub fn tag(self) -> String {
        format!("{OWN_PREFIX}{:08x}_", self.0)
    }
}

/// A device name shown to the user, safe to embed in module arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label(String);

impl Label {
    /// Drops the characters that would end the quoting around it.
    pub fn new(raw: &str) -> Self {
        Self(
            raw.chars()
                .filter(|c| !c.is_control() && !"\"'\\".contains(*c))
                .collect(),
        )
    }

    fn property(&self, key: &str) -> String {
        format!("{key}=\"device.description='lanaudio: {}'\"", self.0)
    }
}

/// A microphone we created: audio played into `feed` comes out of it.
#[derive(Debug, PartialEq, Eq)]
pub struct VirtualMic {
    pub feed: SinkName,
    modules: [ModuleId; 2],
}

/// A speaker we created: what apps play on it can be recorded from `monitor`.
#[derive(Debug, PartialEq, Eq)]
pub struct VirtualSpeaker {
    pub monitor: SourceName,
    module: ModuleId,
}

pub fn create_mic(
    pactl: &impl Pactl,
    session: SessionId,
    index: u32,
    label: &Label,
) -> Result<VirtualMic, ServerError> {
    let sink = format!("{}{index}_feed", session.tag());
    let source = format!("{}{index}_mic", session.tag());
    let feed: SinkName = sink.parse()?;

    let sink_module = load_module(
        pactl,
        &[
            "module-null-sink",
            &format!("sink_name={sink}"),
            &label.property("sink_properties"),
        ],
    )?;
    let source_module = load_module(
        pactl,
        &[
            "module-remap-source",
            &format!("master={sink}.monitor"),
            &format!("source_name={source}"),
            &label.property("source_properties"),
        ],
    )
    .inspect_err(|_| {
        // Do not leave half a microphone behind. The original error matters
        // more than a failure to tidy up, which session cleanup will retry.
        let _ = unload_module(pactl, sink_module);
    })?;

    Ok(VirtualMic {
        feed,
        modules: [sink_module, source_module],
    })
}

pub fn create_speaker(
    pactl: &impl Pactl,
    session: SessionId,
    index: u32,
    label: &Label,
) -> Result<VirtualSpeaker, ServerError> {
    let sink = format!("{}{index}_speaker", session.tag());
    let monitor: SourceName = format!("{sink}.monitor").parse()?;
    let module = load_module(
        pactl,
        &[
            "module-null-sink",
            &format!("sink_name={sink}"),
            &label.property("sink_properties"),
        ],
    )?;
    Ok(VirtualSpeaker { monitor, module })
}

impl VirtualMic {
    pub fn remove(self, pactl: &impl Pactl) -> Result<(), ServerError> {
        let [sink, source] = self.modules;
        let first = unload_module(pactl, source);
        unload_module(pactl, sink).and(first)
    }
}

impl VirtualSpeaker {
    pub fn remove(self, pactl: &impl Pactl) -> Result<(), ServerError> {
        unload_module(pactl, self.module)
    }
}

/// Module numbers in `pactl list short modules` that were created by us,
/// newest first so dependants go before what they depend on.
fn own_modules(listing: &str) -> Vec<ModuleId> {
    let mut ids: Vec<ModuleId> = listing
        .lines()
        .filter(|line| line.contains(OWN_PREFIX))
        .filter_map(|line| line.split_whitespace().next()?.parse().ok().map(ModuleId))
        .collect();
    ids.reverse();
    ids
}

/// Removes devices left over from an earlier run.
pub fn remove_stale(pactl: &impl Pactl) -> Result<usize, ServerError> {
    let stale = own_modules(&pactl.run(&["list", "short", "modules"])?);
    for id in &stale {
        unload_module(pactl, *id)?;
    }
    Ok(stale.len())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    /// Records calls, numbers modules from 1 and can fail on a chosen word.
    #[derive(Default)]
    struct Fake {
        calls: RefCell<Vec<String>>,
        loaded: RefCell<u32>,
        fail_on: Option<&'static str>,
        listing: &'static str,
    }

    impl Pactl for Fake {
        fn run(&self, args: &[&str]) -> Result<String, ServerError> {
            let call = args.join(" ");
            self.calls.borrow_mut().push(call.clone());
            if self.fail_on.is_some_and(|word| call.contains(word)) {
                return Err(ServerError::Failed("boom".into()));
            }
            Ok(match args[0] {
                "load-module" => {
                    *self.loaded.borrow_mut() += 1;
                    format!("{}\n", self.loaded.borrow())
                }
                "list" => self.listing.to_owned(),
                _ => String::new(),
            })
        }
    }

    const SESSION: SessionId = SessionId(0xab);

    #[test]
    fn mic_is_a_null_sink_plus_a_source_remapping_it() {
        let fake = Fake::default();
        let mic = create_mic(&fake, SESSION, 3, &Label::new("Shure")).unwrap();
        assert_eq!(mic.feed.as_str(), "lanaudio_000000ab_3_feed");
        let calls = fake.calls.borrow();
        assert!(calls[0].starts_with("load-module module-null-sink"));
        assert!(calls[1].contains("master=lanaudio_000000ab_3_feed.monitor"));
        assert!(calls[1].contains("device.description='lanaudio: Shure'"));
    }

    #[test]
    fn removing_a_mic_unloads_the_source_before_its_sink() {
        let fake = Fake::default();
        let mic = create_mic(&fake, SESSION, 0, &Label::new("m")).unwrap();
        mic.remove(&fake).unwrap();
        assert_eq!(
            fake.calls.borrow()[2..],
            ["unload-module 2", "unload-module 1"]
        );
    }

    #[test]
    fn a_half_created_mic_is_rolled_back() {
        let fake = Fake {
            fail_on: Some("remap-source"),
            ..Fake::default()
        };
        assert!(create_mic(&fake, SESSION, 0, &Label::new("m")).is_err());
        assert_eq!(
            fake.calls.borrow().last().map(String::as_str),
            Some("unload-module 1")
        );
    }

    #[test]
    fn speaker_is_recorded_through_its_monitor() {
        let speaker = create_speaker(&Fake::default(), SESSION, 1, &Label::new("s")).unwrap();
        assert_eq!(
            speaker.monitor.as_str(),
            "lanaudio_000000ab_1_speaker.monitor"
        );
    }

    #[test]
    fn labels_cannot_break_out_of_their_quotes() {
        assert_eq!(Label::new("a'b\"c\\d\ne"), Label::new("abcde"));
    }

    #[test]
    fn only_our_stale_modules_are_removed_newest_first() {
        let fake = Fake {
            listing: "5\tmodule-null-sink\tsink_name=lanaudio_x\n\
                      6\tmodule-null-sink\tsink_name=obs\n\
                      7\tmodule-remap-source\tmaster=lanaudio_x.monitor\n",
            ..Fake::default()
        };
        assert_eq!(remove_stale(&fake).unwrap(), 2);
        assert_eq!(
            fake.calls.borrow()[1..],
            ["unload-module 7", "unload-module 5"]
        );
    }

    #[test]
    fn non_numeric_load_output_is_an_error() {
        struct Nonsense;
        impl Pactl for Nonsense {
            fn run(&self, _: &[&str]) -> Result<String, ServerError> {
                Ok("Failure".into())
            }
        }
        assert!(matches!(
            create_speaker(&Nonsense, SESSION, 0, &Label::new("s")),
            Err(ServerError::BadModuleId(_))
        ));
    }
}
