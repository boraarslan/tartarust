/// Per-key pressure report, sent on USB interface 1 in DRIVER mode. The descriptor also declares
/// 0x04 and 0x05 with the same shape, but only 0x06 was observed streaming on hardware.
pub const ANALOG_REPORT_ID: u8 = 0x06;

/// The HID descriptor's report count.
pub const ANALOG_KEY_COUNT: usize = 23;

pub const ANALOG_FRAME_LENGTH: usize = 1 + ANALOG_KEY_COUNT;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnalogFrame {
    /// 0 is released, 0xFF fully actuated. Indexed by byte position in the report, not by physical key.
    pub pressures: [u8; ANALOG_KEY_COUNT],
}

impl AnalogFrame {
    pub fn decode(frame: &[u8]) -> Option<Self> {
        if frame.len() < ANALOG_FRAME_LENGTH || frame[0] != ANALOG_REPORT_ID {
            return None;
        }
        let mut pressures = [0u8; ANALOG_KEY_COUNT];
        pressures.copy_from_slice(&frame[1..ANALOG_FRAME_LENGTH]);
        Some(Self { pressures })
    }

    pub fn is_active(&self) -> bool {
        self.pressures.iter().any(|&pressure| pressure != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_valid_0x06_frame() {
        let mut raw_frame = [0u8; ANALOG_FRAME_LENGTH];
        raw_frame[0] = ANALOG_REPORT_ID;
        for (index, byte) in raw_frame[1..].iter_mut().enumerate() {
            *byte = (index * 10) as u8;
        }
        let frame = AnalogFrame::decode(&raw_frame).expect("0x06 frame decodes");
        assert_eq!(frame.pressures.len(), 23);
        assert_eq!(frame.pressures[0], 0);
        assert_eq!(frame.pressures[5], 50);
        assert_eq!(frame.pressures[22], 220);
        assert!(frame.is_active());
    }

    #[test]
    fn all_zero_frame_is_inactive() {
        let mut raw_frame = [0u8; ANALOG_FRAME_LENGTH];
        raw_frame[0] = ANALOG_REPORT_ID;
        let frame = AnalogFrame::decode(&raw_frame).unwrap();
        assert!(!frame.is_active());
    }

    #[test]
    fn wrong_report_id_rejected() {
        for report_id in [0x01u8, 0x04, 0x05] {
            let mut raw_frame = [0u8; ANALOG_FRAME_LENGTH];
            raw_frame[0] = report_id;
            assert_eq!(
                AnalogFrame::decode(&raw_frame),
                None,
                "id 0x{report_id:02x} must not decode"
            );
        }
    }

    #[test]
    fn short_frame_rejected() {
        let truncated_frame = [ANALOG_REPORT_ID, 0xFF, 0xC3];
        assert_eq!(AnalogFrame::decode(&truncated_frame), None);
        assert_eq!(AnalogFrame::decode(&[]), None);
    }

    #[test]
    fn oversized_frame_reads_first_24_bytes() {
        let mut raw_frame = [0u8; 64];
        raw_frame[0] = ANALOG_REPORT_ID;
        raw_frame[1] = 0xAB;
        raw_frame[ANALOG_FRAME_LENGTH - 1] = 0xCD;
        raw_frame[ANALOG_FRAME_LENGTH] = 0x99;
        let frame = AnalogFrame::decode(&raw_frame).unwrap();
        assert_eq!(frame.pressures[0], 0xAB);
        assert_eq!(frame.pressures[22], 0xCD);
    }
}
