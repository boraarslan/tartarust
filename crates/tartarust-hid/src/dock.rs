//! The Mouse Dock Pro. Its control interface is the one of its pointer, whose reports go to the
//! desktop. This driver never opens the input nodes.

use std::fs::File;

use tartarust_protocol::{RazerReport, dock};

use crate::discover::discover_node;
use crate::error::HidError;
use crate::transport::{ControlNode, HidrawNode, Transport};

const CONTROL_INTERFACE: u8 = 0x00;
/// Tells what [`dock::Notice`] knows.
const NOTICE_INTERFACE: u8 = 0x01;

/// The lower bits of a transaction id, below the address. OpenRazer uses the last number for every
/// command, so it is left out.
const COMMAND_NUMBERS: u8 = 0x1F;

pub struct DockControl<Node: ControlNode = HidrawNode> {
    transport: Transport<Node>,
    next_number: u8,
}

impl DockControl {
    pub fn open() -> Result<Self, HidError> {
        let path = discover_node(dock::PRODUCT_ID, CONTROL_INTERFACE)?;
        Transport::open_path(&path).map(Self::over)
    }
}

impl<Node: ControlNode> DockControl<Node> {
    pub fn over(transport: Transport<Node>) -> Self {
        DockControl {
            transport,
            next_number: 0,
        }
    }

    /// Numbers the commands, so that the answer to an earlier one of the same kind is not taken for
    /// the answer to this one.
    pub fn command(&mut self, mut request: RazerReport) -> Result<RazerReport, HidError> {
        request.transaction_id |= self.next_number;
        self.next_number = (self.next_number + 1) % COMMAND_NUMBERS;
        self.transport.command(&request)
    }
}

/// Reading waits for the next report and fails when the dock is unplugged.
pub fn open_dock_notices() -> Result<File, HidError> {
    let path = discover_node(dock::PRODUCT_ID, NOTICE_INTERFACE)?;
    File::open(&path).map_err(|source| HidError::Io { path, source })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeDock;

    /// The mouse and the dock share the buffer for answers.
    #[test]
    fn every_command_has_a_number_and_keeps_its_address() {
        let dock = FakeDock::new();
        let mut control = DockControl::over(Transport::over(dock.clone()));
        for _ in 0..40 {
            control.command(dock::set_brightness(1)).unwrap();
            control.command(dock::search_mouse()).unwrap();
        }
        let ids: Vec<u8> = dock
            .writes()
            .iter()
            .map(|write| write.transaction_id)
            .collect();
        assert_eq!(ids[..4], [0xE0, 0x01, 0xE2, 0x03]);
        assert!(ids.iter().all(|id| id & 0x1F != 0x1F));
        assert!(ids.windows(3).all(|ids| ids[0] != ids[2]));
    }
}
