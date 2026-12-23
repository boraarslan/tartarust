#![forbid(unsafe_code)]

pub const VENDOR_ID: u16 = 0x1532;
pub const PRODUCT_ID: u16 = 0x0244;

pub const REPORT_SIZE: usize = 90;

pub mod analog;
pub mod command;
pub mod device;
pub mod error;
pub mod lighting;
pub mod report;

pub use analog::{ANALOG_FRAME_LENGTH, ANALOG_KEY_COUNT, ANALOG_REPORT_ID, AnalogFrame};
pub use error::ProtocolError;
pub use report::{RazerReport, Status};
