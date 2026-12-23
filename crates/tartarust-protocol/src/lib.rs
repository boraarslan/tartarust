#![forbid(unsafe_code)]

pub const VENDOR_ID: u16 = 0x1532;
pub const PRODUCT_ID: u16 = 0x0244;

pub const REPORT_SIZE: usize = 90;

pub mod analog;
pub mod command;
pub mod control;
pub mod device;
pub mod dock;
pub mod error;
pub mod lighting;
pub mod mouse_link;
pub mod naga;
pub mod report;
pub mod stored;

pub use analog::{ANALOG_FRAME_LENGTH, ANALOG_KEY_COUNT, ANALOG_REPORT_ID, AnalogFrame};
pub use error::ProtocolError;
pub use report::{RazerReport, Status};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_udev_rule_names_the_devices() {
        let rule = include_str!("../../../docs/packaging/70-tartarust.rules");
        let ids = format!(
            "ATTRS{{idVendor}}==\"{VENDOR_ID:04x}\", ATTRS{{idProduct}}==\"{PRODUCT_ID:04x}\""
        );
        for subsystem in ["input", "hidraw"] {
            assert!(rule.contains(&format!("SUBSYSTEM==\"{subsystem}\", {ids}")));
        }

        let mouse_links = [
            mouse_link::DOCK_PRODUCT_ID,
            mouse_link::NAGA_CABLE_PRODUCT_ID,
            mouse_link::NAGA_DONGLE_PRODUCT_ID,
        ];
        for product in mouse_links.map(|product| format!("{product:04x}")) {
            let is_meant = |line: &&str| line.contains(&product) && !line.starts_with('#');
            let lines: Vec<&str> = rule.lines().filter(is_meant).collect();
            assert_eq!(lines.len(), 2, "{product}");
            assert!(lines[0].starts_with("SUBSYSTEM==\"hidraw\""));
            assert!(
                lines[1].contains("ENV{ID_USB_INTERFACE_NUM}==\"02\""),
                "only the side plate: the pointer stays closed"
            );
        }
    }
}
