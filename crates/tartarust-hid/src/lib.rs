// Not `forbid`: the ioctl calls in `transport` opt back in with a local `allow`.
#![deny(unsafe_code)]

pub mod analog;
pub mod control;
pub mod discover;
pub mod error;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod transport;

pub use analog::{AnalogReader, InputReport};
pub use control::{KeypadControl, ensure_mode, restore_normal_best_effort};
pub use discover::{discover_control_node, discover_node_for_interface};
pub use error::HidError;
pub use transport::{ControlNode, HidrawNode, Transport};
