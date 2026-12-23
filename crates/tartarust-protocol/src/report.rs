use deku::prelude::*;

use crate::{REPORT_SIZE, error::ProtocolError};

/// Values from the `RAZER_CMD_*` macros in OpenRazer `razercommon.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    NewCommand = 0x00,
    Busy = 0x01,
    Successful = 0x02,
    Failure = 0x03,
    Timeout = 0x04,
    NotSupported = 0x05,
}

impl Status {
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0x00 => Some(Self::NewCommand),
            0x01 => Some(Self::Busy),
            0x02 => Some(Self::Successful),
            0x03 => Some(Self::Failure),
            0x04 => Some(Self::Timeout),
            0x05 => Some(Self::NotSupported),
            _ => None,
        }
    }

    /// `Busy` counts as success, as in the OpenRazer driver (`razerkbd_driver.c`): some commands
    /// report it although they succeeded.
    pub fn is_success(self) -> bool {
        matches!(self, Self::Successful | Self::Busy)
    }
}

/// `crc` is not maintained by `to_bytes()`: call [`RazerReport::update_crc`] after changing a
/// covered field.
#[derive(Debug, Clone, PartialEq, Eq, DekuRead, DekuWrite)]
pub struct RazerReport {
    pub status: u8,
    pub transaction_id: u8,
    #[deku(endian = "big")]
    pub remaining_packets: u16,
    pub protocol_type: u8,
    pub data_size: u8,
    pub command_class: u8,
    /// Bit 7 set means a read ("get") command.
    pub command_id: u8,
    pub arguments: [u8; 80],
    pub crc: u8,
    pub reserved: u8,
}

impl RazerReport {
    pub fn new() -> Self {
        Self {
            status: 0x00,
            transaction_id: 0x00,
            remaining_packets: 0x0000,
            protocol_type: 0x00,
            data_size: 0x00,
            command_class: 0x00,
            command_id: 0x00,
            arguments: [0u8; 80],
            crc: 0x00,
            reserved: 0x00,
        }
    }

    /// XOR of serialized bytes 2..=87, so `status` and `transaction_id` are not covered.
    pub fn compute_crc(&self) -> u8 {
        let mut checksum: u8 = 0;
        checksum ^= (self.remaining_packets >> 8) as u8;
        checksum ^= self.remaining_packets as u8;
        checksum ^= self.protocol_type;
        checksum ^= self.data_size;
        checksum ^= self.command_class;
        checksum ^= self.command_id;
        for byte in &self.arguments {
            checksum ^= byte;
        }
        checksum
    }

    pub fn update_crc(&mut self) {
        self.crc = self.compute_crc();
    }

    pub fn verify_crc(&self) -> bool {
        self.crc == self.compute_crc()
    }

    pub fn to_bytes(&self) -> Result<[u8; REPORT_SIZE], ProtocolError> {
        let encoded = DekuContainerWrite::to_bytes(self)?;
        <[u8; REPORT_SIZE]>::try_from(encoded.as_slice())
            .map_err(|_| ProtocolError::InvalidArgument("serialized report was not 90 bytes"))
    }

    pub fn from_bytes(buffer: &[u8; REPORT_SIZE]) -> Result<Self, ProtocolError> {
        let report = Self::try_from(buffer.as_slice())?;
        Ok(report)
    }

    pub fn status(&self) -> Option<Status> {
        Status::from_u8(self.status)
    }
}

impl Default for RazerReport {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut report = RazerReport::new();
        report.transaction_id = 0x1F;
        report.data_size = 0x03;
        report.command_class = 0x0F;
        report.command_id = 0x04;
        report.arguments[0] = 0x01;
        report.arguments[2] = 0x80;
        report.update_crc();

        let bytes = report.to_bytes().expect("serialize");
        assert_eq!(bytes.len(), REPORT_SIZE);
        let parsed = RazerReport::from_bytes(&bytes).expect("parse");
        assert_eq!(parsed, report);
        assert!(parsed.verify_crc());
    }

    #[test]
    fn field_offsets() {
        let mut report = RazerReport::new();
        report.status = 0xAA;
        report.transaction_id = 0xBB;
        report.remaining_packets = 0x1234;
        report.protocol_type = 0xCC;
        report.data_size = 0x05;
        report.command_class = 0x0F;
        report.command_id = 0x84;
        report.arguments[0] = 0x11;
        report.arguments[79] = 0x22;
        report.update_crc();
        report.reserved = 0xDD;

        let bytes = report.to_bytes().unwrap();
        assert_eq!(bytes[0], 0xAA, "status");
        assert_eq!(bytes[1], 0xBB, "transaction_id");
        assert_eq!(
            [bytes[2], bytes[3]],
            [0x12, 0x34],
            "remaining_packets big-endian"
        );
        assert_eq!(bytes[4], 0xCC, "protocol_type");
        assert_eq!(bytes[5], 0x05, "data_size");
        assert_eq!(bytes[6], 0x0F, "command_class");
        assert_eq!(bytes[7], 0x84, "command_id");
        assert_eq!(bytes[8], 0x11, "arguments[0]");
        assert_eq!(bytes[87], 0x22, "arguments[79]");
        assert_eq!(bytes[88], report.crc, "crc at 88");
        assert_eq!(bytes[89], 0xDD, "reserved at 89");
    }

    #[test]
    fn crc_hand_vector() {
        let mut report = RazerReport::new();
        report.transaction_id = 0xFF;
        report.data_size = 0x02;
        report.command_class = 0x00;
        report.command_id = 0x81;
        assert_eq!(report.compute_crc(), 0x83);

        report.update_crc();
        let bytes = report.to_bytes().unwrap();
        let reference = bytes[2..88]
            .iter()
            .fold(0u8, |checksum, &byte| checksum ^ byte);
        assert_eq!(bytes[88], reference);
    }

    #[test]
    fn status_decoding() {
        assert_eq!(Status::from_u8(0x02), Some(Status::Successful));
        assert!(Status::Busy.is_success());
        assert!(Status::Successful.is_success());
        assert!(!Status::Failure.is_success());
        assert_eq!(Status::from_u8(0x42), None);
    }
}
