//! In DRIVER mode the keypad sends no normal keystrokes, so it must be put back in NORMAL on exit.
//! [`DriverModeGuard`] does that on `Drop`. Signal handling is left to the application: a raw SIGINT
//! kills the process without running `Drop`.

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use nix::poll::{PollFd, PollFlags, PollTimeout};
use tartarust_protocol::AnalogFrame;
use tartarust_protocol::device::{self, DEVICE_MODE_DRIVER, DEVICE_MODE_NORMAL};

use crate::discover::{INPUT_INTERFACE, discover_control_node, discover_node_for_interface};
use crate::error::HidError;
use crate::transport::Transport;

const READ_BUFFER_LENGTH: usize = 64;

/// Sending NORMAL may re-enumerate the Pro, which removes the control node for a while.
const REOPEN_DEADLINE: Duration = Duration::from_secs(4);
const REOPEN_POLL: Duration = Duration::from_millis(250);

const EPIPE_RETRY_DELAY: Duration = Duration::from_millis(20);

/// Retries once on a transient EPIPE (USB stall). Only safe for idempotent commands, such as the
/// device-mode ones used here.
fn command_with_epipe_retry(
    transport: &Transport,
    request: &tartarust_protocol::RazerReport,
) -> Result<tartarust_protocol::RazerReport, HidError> {
    match transport.command(request) {
        Err(error) if error.is_epipe_stall() => {
            tracing::debug!("control command hit transient EPIPE; retrying once after 20ms");
            sleep(EPIPE_RETRY_DELAY);
            transport.command(request)
        }
        other => other,
    }
}

/// Construct this before sending DRIVER, so DRIVER is never set without an armed restore.
pub struct DriverModeGuard {
    transport: Transport,
}

impl DriverModeGuard {
    pub fn open() -> Result<Self, HidError> {
        let node = discover_control_node()?;
        let transport = Transport::open_path(&node)?;
        tracing::debug!(node = %node.display(), "armed driver-mode guard on control interface");
        Ok(Self { transport })
    }

    pub fn enter_driver(&self) -> Result<(), HidError> {
        command_with_epipe_retry(
            &self.transport,
            &device::set_device_mode(DEVICE_MODE_DRIVER),
        )?;
        tracing::debug!("device entered DRIVER mode (analog enabled)");
        Ok(())
    }

    pub fn read_mode(&self) -> Result<u8, HidError> {
        let response = command_with_epipe_retry(&self.transport, &device::get_device_mode())?;
        Ok(response.arguments[0])
    }
}

impl Drop for DriverModeGuard {
    fn drop(&mut self) {
        // The Pro may re-enumerate on NORMAL and kill this descriptor mid-send.
        match command_with_epipe_retry(
            &self.transport,
            &device::set_device_mode(DEVICE_MODE_NORMAL),
        ) {
            Ok(_) => match self.read_mode() {
                Ok(DEVICE_MODE_NORMAL) => {
                    tracing::info!("restored device mode: NORMAL (keypad typing OK)");
                    return;
                }
                Ok(reported_mode) => tracing::warn!(
                    mode = reported_mode,
                    "after NORMAL send, device reports a non-NORMAL mode"
                ),
                Err(error) => {
                    tracing::warn!(%error, "NORMAL sent but mode read-back failed; re-checking")
                }
            },
            Err(error) => tracing::warn!(
                %error,
                "NORMAL send on existing fd failed; device may have re-enumerated, reopening"
            ),
        }

        if restore_normal_via_reopen() {
            return;
        }

        tracing::error!(
            "could not confirm the Tartarus Pro is back in NORMAL mode; \
             if the keypad does not type, UNPLUG and REPLUG it to restore"
        );
    }
}

/// For the abort path. `std::process::abort()` skips `Drop`, and closing the descriptor does not take
/// the device out of DRIVER mode, so a panic hook must call this before aborting. Returns whether
/// NORMAL was confirmed.
pub fn restore_normal_best_effort() -> bool {
    try_restore_normal_once().is_some()
}

fn try_restore_normal_once() -> Option<PathBuf> {
    let node = discover_control_node().ok()?;
    let transport = Transport::open_path(&node).ok()?;
    let _ = command_with_epipe_retry(&transport, &device::set_device_mode(DEVICE_MODE_NORMAL));

    match command_with_epipe_retry(&transport, &device::get_device_mode()) {
        Ok(response) if response.arguments[0] == DEVICE_MODE_NORMAL => Some(node),
        _ => None,
    }
}

fn restore_normal_via_reopen() -> bool {
    let deadline = Instant::now() + REOPEN_DEADLINE;
    while Instant::now() < deadline {
        sleep(REOPEN_POLL);
        if let Some(node) = try_restore_normal_once() {
            tracing::info!(node = %node.display(), "restored device mode: NORMAL after reopen");
            return true;
        }
    }
    false
}

/// The device stays in DRIVER mode for as long as this is alive.
pub struct AnalogReader {
    guard: DriverModeGuard,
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

        let guard = DriverModeGuard::open()?;
        guard.enter_driver()?;
        tracing::debug!(node = %input_node.display(), "analog reader open (DRIVER mode)");

        Ok(Self {
            guard,
            input,
            input_node,
            buffer: [0u8; READ_BUFFER_LENGTH],
        })
    }

    pub fn input_path(&self) -> &std::path::Path {
        &self.input_node
    }

    pub fn device_mode(&self) -> Result<u8, HidError> {
        self.guard.read_mode()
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
