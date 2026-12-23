//! For this unnumbered report both SET and GET use a 91-byte hidraw buffer: report id 0x00 at byte
//! 0 and the 90-byte report at bytes 1..91 (kernel `hidraw.rst` and `usbhid_get_raw_report`).

use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tartarust_protocol::{REPORT_SIZE, RazerReport};

use crate::discover::discover_control_node;
use crate::error::HidError;

const FEATURE_BUFFER_LENGTH: usize = REPORT_SIZE + 1;

// The delays and attempt count follow OpenRazer `razerkbd_driver.c`.
const SET_GET_DELAY: Duration = Duration::from_micros(600);
const MAX_ATTEMPTS: u32 = 5;
const RETRY_DELAY: Duration = Duration::from_millis(10);

// Both ioctls are `_IOC_WRITE | _IOC_READ`. A write-only variant for SET yields ENOTTY.
#[allow(unsafe_code)]
mod ioctl {
    use nix::ioctl_readwrite_buf;

    ioctl_readwrite_buf!(hidiocsfeature, b'H', 0x06, u8);
    ioctl_readwrite_buf!(hidiocgfeature, b'H', 0x07, u8);
}

/// The two halves of an exchange with a device. A trait only so that tests can put a
/// scripted device under [`Transport`].
pub trait ControlNode {
    fn set_feature(&self, report: &RazerReport) -> Result<(), HidError>;
    fn get_feature(&self) -> Result<RazerReport, HidError>;
}

pub struct HidrawNode {
    file: File,
    path: PathBuf,
}

impl HidrawNode {
    pub fn open(path: &Path) -> Result<Self, HidError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|source| HidError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        tracing::debug!(node = %path.display(), "opened control interface");
        Ok(Self {
            file,
            path: path.to_path_buf(),
        })
    }
}

impl ControlNode for HidrawNode {
    fn set_feature(&self, report: &RazerReport) -> Result<(), HidError> {
        let bytes = report.to_bytes()?;
        let mut buffer = [0u8; FEATURE_BUFFER_LENGTH];
        buffer[0] = 0x00; // report id
        buffer[1..].copy_from_slice(&bytes);

        // SAFETY: `buffer` is a valid, writable `FEATURE_BUFFER_LENGTH`-byte buffer and the fd is an
        // open hidraw node; the ioctl reads/writes within `buffer`.
        #[allow(unsafe_code)]
        let ioctl_result = unsafe { ioctl::hidiocsfeature(self.file.as_raw_fd(), &mut buffer) };
        ioctl_result.map_err(|source| HidError::Ioctl {
            operation: "HIDIOCSFEATURE",
            source,
        })?;
        Ok(())
    }

    fn get_feature(&self) -> Result<RazerReport, HidError> {
        let mut buffer = [0u8; FEATURE_BUFFER_LENGTH];
        buffer[0] = 0x00; // report id

        // SAFETY: as in `set_feature`: valid buffer, open hidraw fd.
        #[allow(unsafe_code)]
        let ioctl_result = unsafe { ioctl::hidiocgfeature(self.file.as_raw_fd(), &mut buffer) };
        let count = ioctl_result.map_err(|source| HidError::Ioctl {
            operation: "HIDIOCGFEATURE",
            source,
        })?;

        check_get_feature_length(count)?;

        let mut report_bytes = [0u8; REPORT_SIZE];
        report_bytes.copy_from_slice(&buffer[1..FEATURE_BUFFER_LENGTH]);
        Ok(RazerReport::from_bytes(&report_bytes)?)
    }
}

pub struct Transport<Node: ControlNode = HidrawNode> {
    node: Node,
}

impl Transport {
    pub fn open() -> Result<Self, HidError> {
        let path = discover_control_node()?;
        Self::open_path(&path)
    }

    pub fn open_path(path: &Path) -> Result<Self, HidError> {
        HidrawNode::open(path).map(Self::over)
    }

    pub fn path(&self) -> &Path {
        &self.node.path
    }
}

impl<Node: ControlNode> Transport<Node> {
    pub fn over(node: Node) -> Self {
        Self { node }
    }

    pub fn command(&self, request: &RazerReport) -> Result<RazerReport, HidError> {
        let mut last_status: Option<u8> = None;

        for attempt in 1..=MAX_ATTEMPTS {
            if attempt > 1 {
                std::thread::sleep(RETRY_DELAY);
            }

            self.node.set_feature(request)?;
            std::thread::sleep(SET_GET_DELAY);
            let response = self.node.get_feature()?;

            if response.command_class != request.command_class
                || response.command_id != request.command_id
            {
                tracing::warn!(
                    attempt,
                    request_class = request.command_class,
                    request_id = request.command_id,
                    response_class = response.command_class,
                    response_id = response.command_id,
                    response_status = response.status,
                    "response header did not echo request (possible framing offset error)"
                );
                continue;
            }

            // Not fatal: Razer devices do not reliably set the response CRC, and OpenRazer never
            // checks it.
            if !response.verify_crc() {
                tracing::warn!(
                    attempt,
                    class = response.command_class,
                    command_id = response.command_id,
                    "response CRC did not verify (non-fatal; device may not set it)"
                );
            }

            match response.status() {
                Some(status) if status.is_success() => return Ok(response),
                decoded_status => {
                    last_status = Some(response.status);
                    tracing::debug!(
                        attempt,
                        status = response.status,
                        ?decoded_status,
                        "device returned non-success status; retrying"
                    );
                }
            }
        }

        if let Some(status) = last_status {
            Err(HidError::DeviceStatus {
                status,
                attempts: MAX_ATTEMPTS,
            })
        } else {
            Err(HidError::ResponseMismatch {
                attempts: MAX_ATTEMPTS,
            })
        }
    }
}

/// A control-IN can short-return a positive count without an ioctl error, and the zero-filled tail
/// would parse as a plausible report. A valid read counts 90 bytes (body only) or 91 (with the
/// report id), so requiring 91 would reject valid reads.
fn check_get_feature_length(count: nix::libc::c_int) -> Result<(), HidError> {
    let read = count.max(0) as usize;
    if read < REPORT_SIZE {
        return Err(HidError::ShortRead {
            read,
            needed: REPORT_SIZE,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_report_lengths_accepted() {
        assert!(check_get_feature_length(REPORT_SIZE as nix::libc::c_int).is_ok());
        assert!(check_get_feature_length(FEATURE_BUFFER_LENGTH as nix::libc::c_int).is_ok());
    }

    #[test]
    fn short_read_rejected() {
        let error = check_get_feature_length(8).unwrap_err();
        match error {
            HidError::ShortRead { read, needed } => {
                assert_eq!(read, 8);
                assert_eq!(needed, REPORT_SIZE);
            }
            other => panic!("expected ShortRead, got {other:?}"),
        }
        assert!(matches!(
            check_get_feature_length(0),
            Err(HidError::ShortRead { read: 0, .. })
        ));
        assert!(check_get_feature_length((REPORT_SIZE - 1) as nix::libc::c_int).is_err());
    }

    #[test]
    fn negative_count_rejected() {
        assert!(matches!(
            check_get_feature_length(-1),
            Err(HidError::ShortRead { read: 0, .. })
        ));
    }
}
