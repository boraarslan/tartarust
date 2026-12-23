use std::fs;
use std::path::{Path, PathBuf};

use tartarust_protocol::{PRODUCT_ID, VENDOR_ID};

use crate::error::HidError;

const SYSFS_HIDRAW_DIRECTORY: &str = "/sys/class/hidraw";

/// hidraw node numbers are not stable across reboots, so nodes are matched by USB id and interface
/// number. This interface takes the 90-byte control feature reports.
pub const CONTROL_INTERFACE: u8 = 0x02;
/// Carries keyboard input, including the analog input reports (ids 0x04, 0x05 and 0x06).
pub const INPUT_INTERFACE: u8 = 0x01;

pub fn discover_control_node() -> Result<PathBuf, HidError> {
    discover_node_for_interface(CONTROL_INTERFACE)
}

pub fn discover_node_for_interface(interface: u8) -> Result<PathBuf, HidError> {
    let entries = match fs::read_dir(SYSFS_HIDRAW_DIRECTORY) {
        Ok(entries) => entries,
        Err(_) => return Err(HidError::DeviceNotFound),
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("hidraw") {
            continue;
        }
        let sysfs_node = entry.path();

        if !hid_id_matches(&sysfs_node, VENDOR_ID, PRODUCT_ID) {
            continue;
        }
        if interface_number(&sysfs_node) == Some(interface) {
            let device_node = PathBuf::from("/dev").join(name.as_ref());
            tracing::debug!(node = %device_node.display(), interface, "found Tartarus Pro interface");
            return Ok(device_node);
        }
    }

    Err(HidError::DeviceNotFound)
}

fn hid_id_matches(sysfs_node: &Path, vendor: u16, product: u16) -> bool {
    let uevent = sysfs_node.join("device/uevent");
    let Ok(text) = fs::read_to_string(&uevent) else {
        return false;
    };
    let expected = format!("0003:{:08X}:{:08X}", vendor, product);
    text.lines()
        .filter_map(|line| line.strip_prefix("HID_ID="))
        .any(|value| value.eq_ignore_ascii_case(&expected))
}

fn interface_number(sysfs_node: &Path) -> Option<u8> {
    let device = fs::canonicalize(sysfs_node.join("device")).ok()?;
    let mut directory: &Path = &device;

    // `bInterfaceNumber` is on an ancestor of the HID device directory.
    for _ in 0..6 {
        let candidate = directory.join("bInterfaceNumber");
        if let Ok(contents) = fs::read_to_string(&candidate) {
            return u8::from_str_radix(contents.trim(), 16).ok();
        }
        directory = directory.parent()?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hid_id_format() {
        let expected = format!("0003:{:08X}:{:08X}", VENDOR_ID, PRODUCT_ID);
        assert_eq!(expected, "0003:00001532:00000244");
    }
}
