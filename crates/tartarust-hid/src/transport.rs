//! For this unnumbered report both SET and GET use a 91-byte hidraw buffer: report id 0x00 at byte
//! 0 and the 90-byte report at bytes 1..91 (kernel `hidraw.rst` and `usbhid_get_raw_report`).

use std::fs::{File, OpenOptions, TryLockError};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tartarust_protocol::lighting::ZERO_LED;
use tartarust_protocol::{REPORT_SIZE, RazerReport, Status};

use crate::discover::discover_control_node;
use crate::error::HidError;

const FEATURE_BUFFER_LENGTH: usize = REPORT_SIZE + 1;

/// As in OpenRazer `razerkbd_driver.c`. The keypad needs no longer: its first answer has always
/// been the right one.
const SET_GET_DELAY: Duration = Duration::from_micros(600);
const MAX_READS: u32 = 10;
const READ_AGAIN_DELAY: Duration = Duration::from_millis(10);

/// About 96 ms after another program changes a stored setting, the keypad saves it. For 42 ms it then
/// refuses every command with a USB stall, and an answer it was sending is cut off (measured with
/// firmware v1.02). The attempts have to outlast that.
const MAX_SENDS: u32 = 12;
const STALL_DELAY: Duration = Duration::from_millis(10);

const READ_COMMAND_BIT: u8 = 0x80;
const LED_ARGUMENT: usize = 1;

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
    /// Locks the node. The device has one buffer for answers, so two programs would read each
    /// other's, and either could switch the mode under the other.
    pub fn open(path: &Path) -> Result<Self, HidError> {
        let node = Self::open_without_lock(path)?;
        node.file.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => HidError::InUse {
                path: path.to_path_buf(),
            },
            TryLockError::Error(source) => HidError::Io {
                path: path.to_path_buf(),
                source,
            },
        })?;
        Ok(node)
    }

    pub(crate) fn open_without_lock(path: &Path) -> Result<Self, HidError> {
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

    /// Every command of this driver may be sent twice without harm.
    pub fn command(&self, request: &RazerReport) -> Result<RazerReport, HidError> {
        let mut sends = 1;
        loop {
            match self.exchange(request) {
                Err(error) if error.is_interruption() && sends < MAX_SENDS => {
                    tracing::debug!(sends, %error, "the device interrupted a command");
                    sends += 1;
                    std::thread::sleep(STALL_DELAY);
                }
                outcome => return outcome,
            }
        }
    }

    fn exchange(&self, request: &RazerReport) -> Result<RazerReport, HidError> {
        self.node.set_feature(request)?;
        std::thread::sleep(SET_GET_DELAY);

        for read in 1..=MAX_READS {
            if read > 1 {
                std::thread::sleep(READ_AGAIN_DELAY);
            }
            let answer = self.node.get_feature()?;
            if !is_answer_to(&answer, request) {
                tracing::debug!(
                    read,
                    request_class = request.command_class,
                    request_id = request.command_id,
                    answer_class = answer.command_class,
                    answer_id = answer.command_id,
                    "read the answer to another command"
                );
                continue;
            }

            match answer.status() {
                Some(Status::Successful) => return Ok(answer),
                Some(Status::Busy | Status::NewCommand) => {
                    tracing::debug!(read, status = answer.status, "the device is not done yet");
                }
                _ => {
                    return Err(HidError::DeviceStatus {
                        status: answer.status,
                    });
                }
            }
        }
        Err(HidError::NoAnswer { reads: MAX_READS })
    }
}

/// A read that comes too early returns the answer to the command before. A write is answered with its
/// own arguments, except that the keypad fills in the LED if the request named none (recorded with
/// firmware v1.02: only the custom frame effect does this).
fn is_answer_to(answer: &RazerReport, request: &RazerReport) -> bool {
    let is_read = request.command_id & READ_COMMAND_BIT != 0;
    let echoes_arguments = || {
        let mut expected = request.arguments;
        if expected[LED_ARGUMENT] == ZERO_LED {
            expected[LED_ARGUMENT] = answer.arguments[LED_ARGUMENT];
        }
        answer.arguments == expected
    };

    answer.transaction_id == request.transaction_id
        && answer.remaining_packets == request.remaining_packets
        && answer.command_class == request.command_class
        && answer.command_id == request.command_id
        && (is_read || echoes_arguments())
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
    use crate::fake::{FakeKeypad, Fault};
    use tartarust_protocol::{device, lighting};

    fn answer_after(faults: impl IntoIterator<Item = Fault>) -> Result<RazerReport, HidError> {
        let keypad = FakeKeypad::new(Duration::ZERO);
        let transport = Transport::over(keypad.clone());
        transport.command(&device::set_brightness(1)).unwrap();
        keypad.fail_next(faults);
        let outcome = transport.command(&device::set_brightness(2));
        if outcome.is_ok() {
            assert_eq!(keypad.writes().last(), Some(&device::set_brightness(2)));
        }
        outcome
    }

    #[test]
    fn early_and_busy_answers_are_read_again() {
        let answer = answer_after([Fault::PreviousAnswer, Fault::Busy, Fault::Busy]).unwrap();
        assert_eq!(answer.arguments, device::set_brightness(2).arguments);
        assert!(matches!(
            answer_after([Fault::Busy; MAX_READS as usize]),
            Err(HidError::NoAnswer { reads: MAX_READS })
        ));
    }

    #[test]
    fn a_rejection_is_final_and_a_stall_passes() {
        let rejection = answer_after([Fault::Rejected]).unwrap_err();
        assert!(rejection.is_rejection());
        assert!(answer_after([Fault::Stall; MAX_SENDS as usize - 1]).is_ok());
        assert!(answer_after([Fault::CutOff, Fault::Stall]).is_ok());
        assert!(
            answer_after([Fault::Stall; MAX_SENDS as usize])
                .unwrap_err()
                .is_epipe_stall()
        );
    }

    #[test]
    fn only_an_unnamed_led_may_be_filled_in() {
        let request = lighting::effect_custom_frame();
        let mut answer = request.clone();
        answer.arguments[LED_ARGUMENT] = lighting::BACKLIGHT_LED;
        assert!(is_answer_to(&answer, &request));

        let request = lighting::effect_spectrum();
        let mut answer = request.clone();
        answer.arguments[LED_ARGUMENT] = ZERO_LED;
        assert!(!is_answer_to(&answer, &request));
    }

    #[test]
    fn a_node_has_one_owner() {
        let path = std::env::temp_dir().join(format!("tartarust-lock-{}", std::process::id()));
        std::fs::write(&path, "").unwrap();
        let owner = HidrawNode::open(&path).unwrap();
        assert!(matches!(
            HidrawNode::open(&path),
            Err(HidError::InUse { .. })
        ));
        assert!(HidrawNode::open_without_lock(&path).is_ok());

        drop(owner);
        assert!(HidrawNode::open(&path).is_ok());
        std::fs::remove_file(&path).unwrap();
    }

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
