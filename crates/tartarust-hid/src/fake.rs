//! A keypad that exists only in memory. Clones share one device, so a test hands one to
//! the code under test and keeps another to steer and inspect it.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use nix::errno::Errno;
use tartarust_protocol::{RazerReport, Status, device};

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
    writes: Vec<RazerReport>,
    answer: RazerReport,
}

impl FakeKeypad {
    pub fn new(command_duration: Duration) -> Self {
        FakeKeypad {
            device: Arc::new(FakeDevice {
                state: Mutex::new(FakeState {
                    condition: Condition::Answering,
                    writes: Vec::new(),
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

    /// Every command that changes something, oldest first.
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

        let mut answer = report.clone();
        answer.status = Status::Successful as u8;
        if *report == device::get_firmware_version() {
            answer.arguments[..FIRMWARE.len()].copy_from_slice(&FIRMWARE);
        } else if *report == device::get_serial() {
            answer.arguments[..SERIAL.len()].copy_from_slice(SERIAL.as_bytes());
        } else {
            state.writes.push(report.clone());
        }
        answer.update_crc();
        state.answer = answer;
        drop(state);

        std::thread::sleep(self.device.command_duration);
        Ok(())
    }

    fn get_feature(&self) -> Result<RazerReport, HidError> {
        Ok(self.state().answer.clone())
    }
}
