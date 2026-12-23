use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::Duration;

use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout};
use tartarust_protocol::AnalogFrame;

use crate::discover::{INPUT_INTERFACE, discover_node_for_interface};
use crate::error::HidError;

const READ_BUFFER_LENGTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputReport {
    Pressure(AnalogFrame),
    /// In NORMAL mode the same interface sends the grid as normal keys.
    Other,
}

/// Reads the pressure reports, which the keypad sends in DRIVER mode only. Open it before the mode is
/// set, or the first reports are lost.
pub struct AnalogReader {
    input: File,
    input_node: PathBuf,
    buffer: [u8; READ_BUFFER_LENGTH],
}

impl AnalogReader {
    pub fn open() -> Result<Self, HidError> {
        let input_node = discover_node_for_interface(INPUT_INTERFACE)?;
        let input = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NONBLOCK)
            .open(&input_node)
            .map_err(|source| HidError::Io {
                path: input_node.clone(),
                source,
            })?;

        Ok(Self::over(input, input_node))
    }

    /// `input` must not block.
    pub(crate) fn over(input: File, input_node: PathBuf) -> Self {
        Self {
            input,
            input_node,
            buffer: [0u8; READ_BUFFER_LENGTH],
        }
    }

    pub fn input_path(&self) -> &std::path::Path {
        &self.input_node
    }

    /// Returns `None` when no report waits.
    pub fn next_report(&mut self) -> Result<Option<InputReport>, HidError> {
        let outcome = match self.input.read(&mut self.buffer) {
            Ok(0) => Err(ErrorKind::UnexpectedEof.into()),
            Ok(byte_count) => Ok(byte_count),
            Err(error)
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
            {
                return Ok(None);
            }
            Err(error) => Err(error),
        };
        let byte_count = outcome.map_err(|source| HidError::Io {
            path: self.input_node.clone(),
            source,
        })?;

        Ok(Some(
            match AnalogFrame::decode(&self.buffer[..byte_count]) {
                Some(frame) => InputReport::Pressure(frame),
                None => InputReport::Other,
            },
        ))
    }

    /// Waits for a pressure report. Returns `None` after `timeout` or when something else arrived. The
    /// keypad only reports changes, so silence is normal.
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<AnalogFrame>, HidError> {
        let timeout = PollTimeout::try_from(timeout).unwrap_or(PollTimeout::MAX);
        let mut descriptors = [PollFd::new(self.input.as_fd(), PollFlags::POLLIN)];
        match nix::poll::poll(&mut descriptors, timeout) {
            Ok(_) | Err(Errno::EINTR) => {}
            Err(error) => {
                return Err(HidError::Io {
                    path: self.input_node.clone(),
                    source: error.into(),
                });
            }
        }

        match self.next_report()? {
            Some(InputReport::Pressure(frame)) => Ok(Some(frame)),
            Some(InputReport::Other) | None => Ok(None),
        }
    }
}

impl AsFd for AnalogReader {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.input.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tartarust_protocol::ANALOG_FRAME_LENGTH;

    #[test]
    fn read_buffer_fits_a_full_frame() {
        const { assert!(ANALOG_FRAME_LENGTH <= READ_BUFFER_LENGTH) };
    }
}
