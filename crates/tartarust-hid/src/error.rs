use std::path::PathBuf;

use tartarust_protocol::ProtocolError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum HidError {
    #[error("no Tartarus Pro control interface (1532:0244, interface 2) found")]
    DeviceNotFound,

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

    #[error("device returned status 0x{status:02x} after {attempts} attempt(s)")]
    DeviceStatus { status: u8, attempts: u32 },

    #[error("response did not match request after {attempts} attempt(s)")]
    ResponseMismatch { attempts: u32 },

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

    /// An `EPIPE` (USB stall) happens occasionally on the send phase. `Transport::command` does not
    /// retry it, so callers that need the write to land should retry once after about 20ms.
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
