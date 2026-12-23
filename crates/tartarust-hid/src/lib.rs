// Not `forbid`: the ioctl calls in `transport` opt back in with a local `allow`.
#![deny(unsafe_code)]

pub mod analog;
pub mod discover;
pub mod error;
pub mod transport;

pub use analog::{AnalogReader, DriverModeGuard, restore_normal_best_effort};
pub use discover::{discover_control_node, discover_node_for_interface};
pub use error::HidError;
pub use transport::Transport;
