//! The control interface of the mouse's cable or dongle, or of the Mouse Dock Pro. On the dock it is
//! the interface of the pointer, whose reports go to the desktop.

use std::fs::File;

use tartarust_protocol::RazerReport;

use crate::discover::discover_node;
use crate::error::HidError;
use crate::transport::{ControlNode, HidrawNode, Transport};

/// Tells what [`tartarust_protocol::mouse_link::Notice`] knows.
const NOTICE_INTERFACE: u8 = 0x01;

/// The lower bits of a transaction id, below the address. OpenRazer uses the last number for every
/// command, so it is left out.
const COMMAND_NUMBERS: u8 = 0x1F;

/// Another program that talks to the device can take an answer away.
const ATTEMPTS: u32 = 4;

pub struct MouseControl<Node: ControlNode = HidrawNode> {
    transport: Transport<Node>,
    next_number: u8,
}

impl MouseControl {
    pub fn open(product: u16, interface: u8) -> Result<Self, HidError> {
        let path = discover_node(product, interface)?;
        Transport::open_path(&path).map(Self::over)
    }
}

impl<Node: ControlNode> MouseControl<Node> {
    pub fn over(transport: Transport<Node>) -> Self {
        MouseControl {
            transport,
            next_number: 0,
        }
    }

    /// Numbers the commands, so that the answer to an earlier one of the same kind is not taken for
    /// the answer to this one. A command without an answer is sent again.
    pub fn command(&mut self, request: RazerReport) -> Result<RazerReport, HidError> {
        let mut attempt = 1;
        loop {
            let mut numbered = request.clone();
            numbered.transaction_id |= self.next_number;
            self.next_number = (self.next_number + 1) % COMMAND_NUMBERS;
            match self.transport.command(&numbered) {
                Err(HidError::NoAnswer { .. }) if attempt < ATTEMPTS => attempt += 1,
                outcome => return outcome,
            }
        }
    }
}

/// Reading waits for the next report and fails when the device is unplugged.
pub fn open_notices(product: u16) -> Result<File, HidError> {
    let path = discover_node(product, NOTICE_INTERFACE)?;
    File::open(&path).map_err(|source| HidError::Io { path, source })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeMouseLink;
    use tartarust_protocol::dock;
    use tartarust_protocol::mouse_link::{Address, set_brightness};

    #[test]
    fn a_command_without_an_answer_is_sent_again() {
        let link = FakeMouseLink::new();
        let mut control = MouseControl::over(Transport::over(link.clone()));
        link.lose_answers(ATTEMPTS - 1);
        assert!(control.command(set_brightness(Address::Dock, 7)).is_ok());
        assert_eq!(link.dock_light().1, 7);
        link.lose_answers(ATTEMPTS);
        assert!(control.command(set_brightness(Address::Dock, 8)).is_err());
    }

    /// The mouse and the dock share the buffer for answers.
    #[test]
    fn every_command_has_a_number_and_keeps_its_address() {
        let link = FakeMouseLink::new();
        let mut control = MouseControl::over(Transport::over(link.clone()));
        for _ in 0..40 {
            control.command(set_brightness(Address::Dock, 1)).unwrap();
            control.command(dock::search_mouse()).unwrap();
        }
        let ids: Vec<u8> = link
            .writes()
            .iter()
            .map(|write| write.transaction_id)
            .collect();
        assert_eq!(ids[..4], [0xE0, 0x01, 0xE2, 0x03]);
        assert!(ids.iter().all(|id| id & 0x1F != 0x1F));
        assert!(ids.windows(3).all(|ids| ids[0] != ids[2]));
    }
}
