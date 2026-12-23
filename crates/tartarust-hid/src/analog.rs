use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::time::Duration;

use nix::poll::{PollFd, PollFlags, PollTimeout};
use tartarust_protocol::AnalogFrame;

use crate::discover::{INPUT_INTERFACE, discover_node_for_interface};
use crate::error::HidError;

const READ_BUFFER_LENGTH: usize = 64;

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
            .open(&input_node)
            .map_err(|source| HidError::Io {
                path: input_node.clone(),
                source,
            })?;

        Ok(Self {
            input,
            input_node,
            buffer: [0u8; READ_BUFFER_LENGTH],
        })
    }

    pub fn input_path(&self) -> &std::path::Path {
        &self.input_node
    }

    /// Returns `Ok(None)` on timeout, on a non-analog report and on `EINTR`, so the caller can
    /// re-check its stop flag. The device only reports on key-state change, so idle silence is
    /// normal.
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<AnalogFrame>, HidError> {
        let borrowed_input = self.input.as_fd();
        let mut poll_descriptors = [PollFd::new(borrowed_input, PollFlags::POLLIN)];

        // Round a sub-millisecond timeout up to 1ms so it blocks instead of busy-spinning.
        let timeout_milliseconds = timeout.as_millis().min(i32::MAX as u128) as i32;
        let timeout_milliseconds = if timeout_milliseconds == 0 && !timeout.is_zero() {
            1
        } else {
            timeout_milliseconds
        };
        let poll_timeout = PollTimeout::try_from(timeout_milliseconds).unwrap_or(PollTimeout::MAX);

        match nix::poll::poll(&mut poll_descriptors, poll_timeout) {
            Ok(0) => return Ok(None),
            Ok(_) => {}
            Err(nix::errno::Errno::EINTR) => return Ok(None),
            Err(source) => {
                return Err(HidError::Io {
                    path: self.input_node.clone(),
                    source: std::io::Error::from_raw_os_error(source as i32),
                });
            }
        }

        let returned_events = poll_descriptors[0].revents().unwrap_or(PollFlags::empty());
        if !returned_events.contains(PollFlags::POLLIN) {
            // After an unplug hidraw stays in ERR/HUP forever. Treating that as idle would
            // busy-spin with keys stuck down.
            if returned_events
                .intersects(PollFlags::POLLERR | PollFlags::POLLHUP | PollFlags::POLLNVAL)
            {
                return Err(HidError::Io {
                    path: self.input_node.clone(),
                    source: std::io::Error::other(format!(
                        "poll reported {returned_events:?} (device unplugged?)"
                    )),
                });
            }
            return Ok(None);
        }

        let byte_count = match self.input.read(&mut self.buffer) {
            Ok(0) => return Ok(None),
            Ok(byte_count) => byte_count,
            Err(error) if error.raw_os_error() == Some(nix::errno::Errno::EAGAIN as i32) => {
                return Ok(None);
            }
            Err(error) if error.raw_os_error() == Some(nix::errno::Errno::EINTR as i32) => {
                return Ok(None);
            }
            Err(source) => {
                return Err(HidError::Io {
                    path: self.input_node.clone(),
                    source,
                });
            }
        };

        Ok(AnalogFrame::decode(&self.buffer[..byte_count]))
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
