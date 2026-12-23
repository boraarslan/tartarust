use crate::report::RazerReport;

/// Not derivable from `(class, id)`: breathing and the other extended-matrix effects share class
/// 0x0F, id 0x02 but need different transaction ids. Values are from OpenRazer `razerkbd_driver.c`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TransactionId {
    Lighting = 0x1F,
    Breathing = 0x3F,
    Standard = 0xFF,
}

impl From<TransactionId> for u8 {
    fn from(transaction_id: TransactionId) -> u8 {
        transaction_id as u8
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub transaction_id: TransactionId,
    pub command_class: u8,
    pub command_id: u8,
    pub data_size: u8,
    pub arguments: [u8; 80],
}

impl Command {
    pub fn new(
        transaction_id: TransactionId,
        command_class: u8,
        command_id: u8,
        data_size: u8,
        arguments: &[u8],
    ) -> Self {
        debug_assert!(arguments.len() <= 80, "command args exceed 80-byte payload");

        let mut payload = [0u8; 80];
        let copied_length = arguments.len().min(80);
        payload[..copied_length].copy_from_slice(&arguments[..copied_length]);

        Self {
            transaction_id,
            command_class,
            command_id,
            data_size,
            arguments: payload,
        }
    }

    pub fn to_report(&self) -> RazerReport {
        let mut report = RazerReport::new();
        report.transaction_id = self.transaction_id.into();
        report.data_size = self.data_size;
        report.command_class = self.command_class;
        report.command_id = self.command_id;
        report.arguments = self.arguments;
        report.update_crc();
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_report_sets_header_and_crc() {
        let command = Command::new(
            TransactionId::Lighting,
            0x0F,
            0x04,
            0x03,
            &[0x01, 0x00, 0x80],
        );
        let report = command.to_report();
        assert_eq!(report.transaction_id, 0x1F);
        assert_eq!(report.command_class, 0x0F);
        assert_eq!(report.command_id, 0x04);
        assert_eq!(report.data_size, 0x03);
        assert_eq!(&report.arguments[..3], &[0x01, 0x00, 0x80]);
        assert!(report.verify_crc());
    }

    #[test]
    fn transaction_id_values() {
        assert_eq!(u8::from(TransactionId::Lighting), 0x1F);
        assert_eq!(u8::from(TransactionId::Breathing), 0x3F);
        assert_eq!(u8::from(TransactionId::Standard), 0xFF);
    }
}
