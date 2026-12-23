// Not `forbid`: the ioctl calls in `transport` opt back in with a local `allow`.
#![deny(unsafe_code)]

pub mod analog;
pub mod control;
pub mod discover;
pub mod dock;
pub mod error;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod transport;

pub use analog::{AnalogReader, InputReport};
pub use control::{KeypadControl, ensure_mode};
pub use discover::{discover_control_node, discover_node};
pub use dock::{DockControl, open_dock_notices};
pub use error::HidError;
pub use transport::{ControlNode, HidrawNode, Transport};
