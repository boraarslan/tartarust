//! Command bytes are from the OpenRazer constructors in `razerchromacommon.c`.

use crate::{
    command::{Command, TransactionId},
    error::ProtocolError,
    lighting::{VARSTORE, ZERO_LED},
    report::RazerReport,
};

pub fn get_firmware_version() -> RazerReport {
    Command::new(TransactionId::Standard, 0x00, 0x81, 0x02, &[]).to_report()
}

pub fn get_serial() -> RazerReport {
    Command::new(TransactionId::Standard, 0x00, 0x82, 0x16, &[]).to_report()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DeviceMode {
    /// The HID keyboard mode the keypad powers on in.
    Normal = 0x00,
    /// Stops normal keystroke HID and emits raw per-key pressure reports on USB interface 1.
    Driver = 0x03,
}

/// Response: arguments[0] = mode, arguments[1] = param.
pub fn get_device_mode() -> RazerReport {
    Command::new(TransactionId::Standard, 0x00, 0x84, 0x02, &[]).to_report()
}

/// The Pro takes transaction id 0x1F here (OpenRazer `razer_set_device_mode`) although this is not
/// a lighting command.
///
/// A caller that sets DRIVER must restore NORMAL on exit, or the keypad stays mute. Restoring it may
/// re-enumerate the device, so rediscover the control node if the descriptor drops.
pub fn set_device_mode(mode: DeviceMode) -> RazerReport {
    Command::new(
        TransactionId::Lighting,
        0x00,
        0x04,
        0x02,
        &[mode as u8, 0x00],
    )
    .to_report()
}

pub fn parse_device_mode(response: &RazerReport) -> Result<DeviceMode, ProtocolError> {
    match response.arguments[0] {
        0x00 => Ok(DeviceMode::Normal),
        0x03 => Ok(DeviceMode::Driver),
        _ => Err(ProtocolError::BadResponse("unknown device mode")),
    }
}

/// Brightness targets `ZERO_LED`, not the backlight LED that effects use.
pub fn set_brightness(level: u8) -> RazerReport {
    Command::new(
        TransactionId::Lighting,
        0x0F,
        0x04,
        0x03,
        &[VARSTORE, ZERO_LED, level],
    )
    .to_report()
}

pub fn get_brightness() -> RazerReport {
    Command::new(
        TransactionId::Lighting,
        0x0F,
        0x84,
        0x03,
        &[VARSTORE, ZERO_LED],
    )
    .to_report()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirmwareVersion {
    pub major: u8,
    pub minor: u8,
}

impl core::fmt::Display for FirmwareVersion {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "v{}.{:02}", self.major, self.minor)
    }
}

pub fn parse_firmware_version(response: &RazerReport) -> FirmwareVersion {
    FirmwareVersion {
        major: response.arguments[0],
        minor: response.arguments[1],
    }
}

pub fn parse_serial(response: &RazerReport) -> Result<String, ProtocolError> {
    let serial_field = &response.arguments[..22];
    let serial_length = serial_field
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(serial_field.len());
    let serial = core::str::from_utf8(&serial_field[..serial_length])
        .map_err(|_| ProtocolError::BadResponse("serial is not valid ASCII/UTF-8"))?;

    Ok(serial.trim().to_string())
}

pub fn parse_brightness(response: &RazerReport) -> u8 {
    response.arguments[2]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_firmware_version_exact_bytes() {
        let bytes = get_firmware_version().to_bytes().unwrap();
        assert_eq!(bytes[0], 0x00, "status");
        assert_eq!(bytes[1], 0xFF, "transaction_id");
        assert_eq!([bytes[2], bytes[3]], [0x00, 0x00], "remaining_packets");
        assert_eq!(bytes[4], 0x00, "protocol_type");
        assert_eq!(bytes[5], 0x02, "data_size");
        assert_eq!(bytes[6], 0x00, "command_class");
        assert_eq!(bytes[7], 0x81, "command_id");
        assert!(bytes[8..88].iter().all(|&byte| byte == 0), "args all zero");
        assert_eq!(bytes[88], 0x83, "crc");
        assert_eq!(bytes[89], 0x00, "reserved");
    }

    #[test]
    fn set_brightness_exact_bytes() {
        let bytes = set_brightness(0x00).to_bytes().unwrap();
        assert_eq!(bytes[1], 0x1F);
        assert_eq!(bytes[5], 0x03);
        assert_eq!(bytes[6], 0x0F);
        assert_eq!(bytes[7], 0x04);
        assert_eq!(&bytes[8..11], &[0x01, 0x00, 0x00]);
        assert_eq!(bytes[88], 0x09, "crc for level 0x00");

        let half_level_bytes = set_brightness(0x80).to_bytes().unwrap();
        assert_eq!(half_level_bytes[10], 0x80);
        assert_eq!(half_level_bytes[88], 0x09 ^ 0x80, "crc tracks level");
    }

    #[test]
    fn set_device_mode_exact_bytes() {
        let bytes = set_device_mode(DeviceMode::Driver).to_bytes().unwrap();
        assert_eq!(bytes[0], 0x00, "status");
        assert_eq!(bytes[1], 0x1F, "transaction_id");
        assert_eq!([bytes[2], bytes[3]], [0x00, 0x00], "remaining_packets");
        assert_eq!(bytes[4], 0x00, "protocol_type");
        assert_eq!(bytes[5], 0x02, "data_size");
        assert_eq!(bytes[6], 0x00, "command_class");
        assert_eq!(bytes[7], 0x04, "command_id");
        assert_eq!(&bytes[8..10], &[0x03, 0x00], "args = [DRIVER, 0x00]");
        assert!(
            bytes[10..88].iter().all(|&byte| byte == 0),
            "trailing args zero"
        );
        // 0x05 matches the Synapse login capture, frame 119.
        assert_eq!(bytes[88], 0x05, "crc for DRIVER mode");
        assert_eq!(bytes[89], 0x00, "reserved");

        let normal_bytes = set_device_mode(DeviceMode::Normal).to_bytes().unwrap();
        assert_eq!(&normal_bytes[8..10], &[0x00, 0x00], "args = [NORMAL, 0x00]");
        assert_eq!(normal_bytes[88], 0x06, "crc for NORMAL mode");

        for mode in [DeviceMode::Normal, DeviceMode::Driver] {
            assert_eq!(parse_device_mode(&set_device_mode(mode)).unwrap(), mode);
        }
    }

    #[test]
    fn parse_firmware_and_serial() {
        let mut response = RazerReport::new();
        response.arguments[0] = 1;
        response.arguments[1] = 5;
        let firmware = parse_firmware_version(&response);
        assert_eq!(firmware, FirmwareVersion { major: 1, minor: 5 });
        assert_eq!(firmware.to_string(), "v1.05");

        let serial = b"PM0000000001\0\0\0\0\0\0\0\0\0\0";
        response.arguments[..22].copy_from_slice(serial);
        assert_eq!(parse_serial(&response).unwrap(), "PM0000000001");
    }
}
