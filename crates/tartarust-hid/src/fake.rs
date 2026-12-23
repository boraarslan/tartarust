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

/// A dock that exists only in memory, with a stored and a live light and two slots.
#[derive(Clone)]
pub struct FakeDock(Arc<Mutex<FakeDockState>>);

struct FakeDockState {
    is_gone: bool,
    is_refusing: bool,
    is_charging: bool,
    /// The arguments behind the zone.
    stored_effect: [u8; 10],
    live_effect: [u8; 10],
    stored_brightness: u8,
    live_brightness: u8,
    /// Whether a mouse is linked, and its product.
    slots: [[u8; 3]; 2],
    writes: Vec<RazerReport>,
    answer: RazerReport,
}

impl FakeDock {
    const STORED_EFFECT: [u8; 10] = [3, 1, 0x28, 1, 9, 9, 9, 9, 9, 9];
    const CHARGE_EFFECT: [u8; 10] = [1, 1, 0x28, 1, 0, 0xFF, 0, 0, 0xFF, 0];
    const EMPTY_SLOT: [u8; 3] = [0, 0xFF, 0xFF];

    pub fn new() -> Self {
        FakeDock(Arc::new(Mutex::new(FakeDockState {
            is_gone: false,
            is_refusing: false,
            is_charging: false,
            stored_effect: Self::STORED_EFFECT,
            live_effect: Self::STORED_EFFECT,
            stored_brightness: 0xFF,
            live_brightness: 0xFF,
            slots: [Self::EMPTY_SLOT; 2],
            writes: Vec::new(),
            answer: RazerReport::new(),
        })))
    }

    pub fn unplug(&self) {
        self.state().is_gone = true;
    }

    /// Refuses every command from now on.
    pub fn refuse(&self) {
        self.state().is_refusing = true;
    }

    /// Puts a linked mouse on the dock, which then shows its charge as a colour.
    pub fn charge(&self) {
        let mut state = self.state();
        state.is_charging = true;
        state.slots[0] = [1, 0x00, 0xE8];
        state.live_effect = Self::CHARGE_EFFECT;
    }

    /// Takes it off again, which brings the stored light back.
    pub fn end_charging(&self) {
        let mut state = self.state();
        state.is_charging = false;
        state.live_effect = state.stored_effect;
        state.live_brightness = state.stored_brightness;
    }

    /// The number of the effect that shows, and the brightness.
    pub fn light(&self) -> (u8, u8) {
        let state = self.state();
        (state.live_effect[0], state.live_brightness)
    }

    pub fn has_stored_light(&self) -> bool {
        let state = self.state();
        state.stored_effect == Self::STORED_EFFECT && state.stored_brightness == 0xFF
    }

    /// Every command that is not a read, oldest first.
    pub fn writes(&self) -> Vec<RazerReport> {
        self.state().writes.clone()
    }

    fn state(&self) -> MutexGuard<'_, FakeDockState> {
        self.0.lock().expect("another test thread panicked")
    }
}

impl Default for FakeDock {
    fn default() -> Self {
        Self::new()
    }
}

impl ControlNode for FakeDock {
    fn set_feature(&self, report: &RazerReport) -> Result<(), HidError> {
        let mut state = self.state();
        if state.is_gone {
            return Err(HidError::Ioctl {
                operation: "HIDIOCSFEATURE",
                source: Errno::ENODEV,
            });
        }

        let mut answer = report.clone();
        answer.status = match state.is_refusing {
            true => Status::NotSupported,
            false => Status::Successful,
        } as u8;
        let arguments = &report.arguments;
        let is_stored = arguments[0] == 1;
        let is_write = report.command_id & 0x80 == 0;
        if is_write {
            state.writes.push(report.clone());
        }

        match (report.command_class, report.command_id) {
            _ if state.is_refusing => {}
            (0x00, 0x87) => answer.arguments[..2].copy_from_slice(&[2, 2]),
            (0x00, 0xBF) => {
                answer.arguments[0] = 2;
                answer.arguments[1..7].copy_from_slice(state.slots.as_flattened());
            }
            (0x00, 0x41) => state.slots[0] = [0, arguments[1], arguments[2]],
            (0x00, 0x42) => {
                let mouse = [arguments[0], arguments[1]];
                for slot in &mut state.slots {
                    if slot[1..] == mouse {
                        *slot = Self::EMPTY_SLOT;
                    }
                }
            }
            (0x0F, 0x02) => {
                let effect = arguments[2..12].try_into().expect("ten bytes");
                match is_stored {
                    true => state.stored_effect = effect,
                    false => state.live_effect = effect,
                }
            }
            (0x0F, 0x04) => match is_stored {
                true => state.stored_brightness = arguments[2],
                false => state.live_brightness = arguments[2],
            },
            (0x0F, 0x82) => {
                let effect = match is_stored {
                    true => state.stored_effect,
                    false => state.live_effect,
                };
                answer.arguments[2..12].copy_from_slice(&effect);
            }
            (0x0F, 0x84) => {
                answer.arguments[2] = match is_stored {
                    true => state.stored_brightness,
                    false => state.live_brightness,
                };
            }
            (0x07, 0x84) => answer.arguments[1] = state.is_charging.into(),
            _ => {}
        }
        state.answer = answer;
        Ok(())
    }

    fn get_feature(&self) -> Result<RazerReport, HidError> {
        Ok(self.state().answer.clone())
    }
}
