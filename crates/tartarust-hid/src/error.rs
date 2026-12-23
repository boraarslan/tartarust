use std::path::PathBuf;

use tartarust_protocol::device::DeviceMode;
use tartarust_protocol::{ProtocolError, Status};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum HidError {
    #[error("the device is not plugged in")]
    DeviceNotFound,

    #[error("another program controls the device through {path}")]
    InUse { path: PathBuf },

    #[error("hidraw I/O error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("ioctl {operation} failed: {source}")]
    Ioctl {
        operation: &'static str,
        #[source]
        source: nix::errno::Errno,
    },

    #[error("device returned status 0x{status:02x}")]
    DeviceStatus { status: u8 },

    #[error("no answer to the command after {reads} reads")]
    NoAnswer { reads: u32 },

    #[error("the keypad is in mode {reported:?} instead of {wanted:?}")]
    WrongMode {
        wanted: DeviceMode,
        reported: DeviceMode,
    },

    #[error("short control-IN read: device transferred {read} bytes, need >= {needed}")]
    ShortRead { read: usize, needed: usize },

    #[error(transparent)]
    Protocol(#[from] ProtocolError),
}

impl HidError {
    /// The expected failure until the udev rule for non-root access is installed.
    pub fn is_permission_denied(&self) -> bool {
        match self {
            HidError::Io { source, .. } => source.kind() == std::io::ErrorKind::PermissionDenied,
            HidError::Ioctl { source, .. } => *source == nix::errno::Errno::EACCES,
            _ => false,
        }
    }

    /// The device understood the command and refused it, so sending it again is pointless.
    pub fn is_rejection(&self) -> bool {
        matches!(self, HidError::DeviceStatus { status }
            if matches!(Status::from_u8(*status), Some(Status::Failure | Status::NotSupported)))
    }

    /// The dock or the dongle works, but the mouse behind it sleeps, is off or out of reach.
    pub fn is_asleep(&self) -> bool {
        matches!(self, HidError::DeviceStatus { status }
            if Status::from_u8(*status) == Some(Status::Timeout))
    }

    /// The device was unplugged.
    pub fn is_gone(&self) -> bool {
        matches!(
            self,
            HidError::Ioctl {
                source: nix::errno::Errno::ENODEV,
                ..
            }
        )
    }

    /// The device was busy with itself, and the command can be sent again.
    pub fn is_interruption(&self) -> bool {
        self.is_epipe_stall() || matches!(self, HidError::ShortRead { .. })
    }

    /// A USB stall.
    pub fn is_epipe_stall(&self) -> bool {
        matches!(
            self,
            HidError::Ioctl {
                source: nix::errno::Errno::EPIPE,
                ..
            }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nix::errno::Errno;

    #[test]
    fn epipe_stall_detection() {
        let stall = HidError::Ioctl {
            operation: "HIDIOCSFEATURE",
            source: Errno::EPIPE,
        };
        assert!(stall.is_epipe_stall());
        assert!(!stall.is_permission_denied());

        let access_denied = HidError::Ioctl {
            operation: "HIDIOCSFEATURE",
            source: Errno::EACCES,
        };
        assert!(!access_denied.is_epipe_stall());
        assert!(access_denied.is_permission_denied());

        assert!(!HidError::DeviceNotFound.is_epipe_stall());
    }

    #[test]
    fn permission_denied_detection() {
        let io_error = HidError::Io {
            path: std::path::PathBuf::from("/dev/hidraw0"),
            source: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        };
        assert!(io_error.is_permission_denied());
        assert!(!io_error.is_epipe_stall());
    }
}
