//! Cameras and other video captures, sent from a V4L2 device on one computer
//! into a v4l2loopback camera on the other.

pub mod backend;
pub mod devices;
pub mod pipeline;
