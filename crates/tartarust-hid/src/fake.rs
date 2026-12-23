//! A keypad that exists only in memory. Clones share one device, so a test hands one to
//! the code under test and keeps another to steer and inspect it.

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use nix::errno::Errno;
use nix::sys::socket::{AddressFamily, SockFlag, SockType, socketpair};
use tartarust_protocol::device::{self, DeviceMode};
use tartarust_protocol::{
    ANALOG_FRAME_LENGTH, ANALOG_KEY_COUNT, ANALOG_REPORT_ID, REPORT_SIZE, RazerReport, Status,
};

use crate::analog::AnalogReader;

use crate::error::HidError;
use crate::transport::ControlNode;

pub const FIRMWARE: [u8; 2] = [1, 2];
pub const SERIAL: &str = "FAKE00000000001";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Condition {
    Answering,
    /// Holds every command until the condition changes, like a stalled USB transfer.
    Stalled,
    Gone,
}

/// What goes wrong with one read of an answer, or with one command for `Stall`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    None,
    PreviousAnswer,
    Busy,
    /// The command is refused and has no effect.
    Rejected,
    /// The answer ends in the middle.
    CutOff,
    /// The command does not reach the device.
    Stall,
}

/// Sends pressure reports to the reader that came with it. Dropping it is like an unplug.
pub struct FakePressure {
    output: File,
}

impl FakePressure {
    /// A socket pair, because like hidraw it keeps the reports apart.
    pub fn pair() -> (Self, AnalogReader) {
        let (output, input) = socketpair(
            AddressFamily::Unix,
            SockType::SeqPacket,
            None,
            SockFlag::SOCK_CLOEXEC | SockFlag::SOCK_NONBLOCK,
        )
        .expect("socket pair");
        let reader = AnalogReader::over(input.into(), "fake pressure".into());
        (
            FakePressure {
                output: output.into(),
            },
            reader,
        )
    }

    pub fn send(&mut self, index: usize, pressure: u8) {
        let mut report = [0; ANALOG_FRAME_LENGTH];
        report[0] = ANALOG_REPORT_ID;
        report[1..][..ANALOG_KEY_COUNT][index] = pressure;
        self.output.write_all(&report).expect("the reader is open");
    }
}

#[derive(Clone)]
pub struct FakeKeypad {
    device: Arc<FakeDevice>,
}

struct FakeDevice {
    state: Mutex<FakeState>,
    condition_changed: Condvar,
    command_duration: Duration,
}

struct FakeState {
    condition: Condition,
    mode: DeviceMode,
    faults: VecDeque<Fault>,
    writes: Vec<RazerReport>,
    previous_answer: RazerReport,
    answer: RazerReport,
}

impl FakeKeypad {
    pub fn new(command_duration: Duration) -> Self {
        FakeKeypad {
            device: Arc::new(FakeDevice {
                state: Mutex::new(FakeState {
                    condition: Condition::Answering,
                    mode: DeviceMode::Normal,
                    faults: VecDeque::new(),
                    writes: Vec::new(),
                    previous_answer: RazerReport::new(),
                    answer: RazerReport::new(),
                }),
                condition_changed: Condvar::new(),
                command_duration,
            }),
        }
    }

    pub fn set_condition(&self, condition: Condition) {
        self.state().condition = condition;
        self.device.condition_changed.notify_all();
    }

    pub fn fail_next(&self, faults: impl IntoIterator<Item = Fault>) {
        self.state().faults.extend(faults);
    }

    pub fn mode(&self) -> DeviceMode {
        self.state().mode
    }

    pub fn set_mode(&self, mode: DeviceMode) {
        self.state().mode = mode;
    }

    /// Every command that changed something, oldest first.
    pub fn writes(&self) -> Vec<RazerReport> {
        self.state().writes.clone()
    }

    fn state(&self) -> MutexGuard<'_, FakeState> {
        self.device
            .state
            .lock()
            .expect("another test thread panicked")
    }
}

impl ControlNode for FakeKeypad {
    fn set_feature(&self, report: &RazerReport) -> Result<(), HidError> {
        let mut state = self
            .device
            .condition_changed
            .wait_while(self.state(), |state| state.condition == Condition::Stalled)
            .expect("another test thread panicked");
        if state.condition == Condition::Gone {
            return Err(HidError::Ioctl {
                operation: "HIDIOCSFEATURE",
                source: Errno::ENODEV,
            });
        }

        if state.faults.front() == Some(&Fault::Stall) {
            state.faults.pop_front();
            return Err(HidError::Ioctl {
                operation: "HIDIOCSFEATURE",
                source: Errno::EPIPE,
            });
        }

        let mut answer = report.clone();
        answer.status = Status::Successful as u8;
        if *report == device::get_firmware_version() {
            answer.arguments[..FIRMWARE.len()].copy_from_slice(&FIRMWARE);
        } else if *report == device::get_serial() {
            answer.arguments[..SERIAL.len()].copy_from_slice(SERIAL.as_bytes());
        } else if *report == device::get_device_mode() {
            answer.arguments[0] = state.mode as u8;
        } else if state.faults.front() != Some(&Fault::Rejected) {
            state.writes.push(report.clone());
            for mode in [DeviceMode::Normal, DeviceMode::Driver] {
                if *report == device::set_device_mode(mode) {
                    state.mode = mode;
                }
            }
        }
        answer.update_crc();
        state.previous_answer = std::mem::replace(&mut state.answer, answer);
        drop(state);

        std::thread::sleep(self.device.command_duration);
        Ok(())
    }

    fn get_feature(&self) -> Result<RazerReport, HidError> {
        let mut state = self.state();
        let status = match state.faults.pop_front() {
            Some(Fault::PreviousAnswer) => return Ok(state.previous_answer.clone()),
            Some(Fault::CutOff) => {
                return Err(HidError::ShortRead {
                    read: 27,
                    needed: REPORT_SIZE,
                });
            }
            Some(Fault::Busy) => Status::Busy,
            Some(Fault::Rejected) => Status::Failure,
            Some(Fault::None | Fault::Stall) | None => Status::Successful,
        };
        let mut answer = state.answer.clone();
        answer.status = status as u8;
        Ok(answer)
    }
}
