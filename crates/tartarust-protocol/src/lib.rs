#![forbid(unsafe_code)]

pub const VENDOR_ID: u16 = 0x1532;
pub const PRODUCT_ID: u16 = 0x0244;

pub const REPORT_SIZE: usize = 90;

pub mod analog;
pub mod command;
pub mod control;
pub mod device;
pub mod error;
pub mod lighting;
pub mod report;

pub use analog::{ANALOG_FRAME_LENGTH, ANALOG_KEY_COUNT, ANALOG_REPORT_ID, AnalogFrame};
pub use error::ProtocolError;
pub use report::{RazerReport, Status};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_udev_rule_names_the_keypad() {
        let rule = include_str!("../../../docs/packaging/70-tartarust.rules");
        let ids = format!(
            "ATTRS{{idVendor}}==\"{VENDOR_ID:04x}\", ATTRS{{idProduct}}==\"{PRODUCT_ID:04x}\""
        );
        for subsystem in ["input", "hidraw"] {
            assert!(rule.contains(&format!("SUBSYSTEM==\"{subsystem}\", {ids}")));
        }
    }
}
