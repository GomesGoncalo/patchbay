//! The Linux tools and conventions this program relies on: PulseAudio and
//! PipeWire through `pactl`, udev's stable device links, V4L2 cameras and the
//! desktops' ways of recording a screen.
//!
//! The other computer is always reached as Linux, through a shell, so this is
//! used there on every platform. On this computer it is used when running on
//! Linux, through [`crate::platform`].

pub mod clipboard;
pub mod lock;
pub mod pactl;
pub mod screen;
pub mod serial;
pub mod udev;
pub mod video;
