//! Devices that exist only in memory. Clones share one device, so a test hands one to
//! the code under test and keeps another to steer and inspect it.

use std::collections::{HashMap, HashSet, VecDeque};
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

/// A dock and a mouse that exist only in memory. A mouse on its cable or dongle is the same without the
/// commands for the dock.
#[derive(Clone)]
pub struct FakeMouseLink(Arc<Mutex<FakeMouseState>>);

struct FakeMouseState {
    is_gone: bool,
    is_on_cable: bool,
    is_refusing: bool,
    is_mouse_asleep: bool,
    is_charging: bool,
    /// 255 is full.
    battery_level: u8,
    lost_answers: u32,
    side_plate: u8,
    /// Whether a mouse is linked, and its product.
    slots: [[u8; 3]; 2],
    settings: HashMap<FakeSetting, FakeValues>,
    /// By class and number of the write command: what counts now and what is stored.
    memory: HashMap<(u8, u8), [Vec<u8>; 2]>,
    /// Confirmed, but it only counts after the next read, because the mouse takes about 25 ms for it.
    next_scroll_mode: Option<RazerReport>,
    refused: HashSet<(u8, u8)>,
    ignored: HashSet<(u8, u8)>,
    writes: Vec<RazerReport>,
    /// Class and number of every command.
    commands: Vec<(u8, u8)>,
    answer: RazerReport,
}

/// A light zone or a button of one of the devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FakeSetting {
    address: u8,
    class: u8,
    id: u8,
    part: u8,
}

/// The arguments behind the part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FakeValues {
    live: [u8; 10],
    stored: [u8; 10],
}

const DOCK_ADDRESS: u8 = 0xE0;
const MOUSE_ADDRESS: u8 = 0x00;
const ADDRESS_BITS: u8 = 0xE0;
const READ_BIT: u8 = 0x80;
pub const DPI: (u8, u8) = (0x04, 0x05);
pub const DPI_STAGES: (u8, u8) = (0x04, 0x06);
pub const POLLING_RATE: (u8, u8) = (0x00, 0x40);
const READ_POLLING_RATE: (u8, u8) = (0x00, 0xC0);
pub const SCROLL_MODE: (u8, u8) = (0x02, 0x30);
pub const SCROLL_ACCELERATION: (u8, u8) = (0x02, 0x16);
pub const SMART_REEL: (u8, u8) = (0x02, 0x17);
pub const SLEEP_AFTER: (u8, u8) = (0x07, 0x03);
pub const LOW_BATTERY: (u8, u8) = (0x07, 0x01);
const LIFT_UNLOCK: (u8, u8) = (0x0B, 0x03);
pub const LIFT_DISTANCES: (u8, u8) = (0x0B, 0x05);
pub const LIFT_MODE: (u8, u8) = (0x0B, 0x0B);
const SPECTRUM: [u8; 10] = [3, 1, 0x28, 1, 9, 9, 9, 9, 9, 9];
const CHARGE_COLOR: [u8; 10] = [1, 1, 0x28, 1, 0, 0xFF, 0, 0, 0xFF, 0];
const EMPTY_SLOT: [u8; 3] = [0, 0xFF, 0xFF];
const NAGA_SLOT: [u8; 3] = [1, 0x00, 0xE8];

impl FakeMouseLink {
    /// The mouse is paired and awake, and shows no light, as the user has stored it.
    pub fn new() -> Self {
        let mut settings = HashMap::new();
        let mut insert = |address, class, id, part, stored| {
            let setting = FakeSetting {
                address,
                class,
                id,
                part,
            };
            let live = stored;
            settings.insert(setting, FakeValues { live, stored });
        };
        for (address, zone, brightness) in [
            (DOCK_ADDRESS, 0x0F, 0xFF),
            (MOUSE_ADDRESS, 0x01, 0),
            (MOUSE_ADDRESS, 0x04, 0),
            (MOUSE_ADDRESS, 0x05, 0),
        ] {
            insert(address, 0x0F, 0x02, zone, SPECTRUM);
            let mut level = [0; 10];
            level[0] = brightness;
            insert(address, 0x0F, 0x04, zone, level);
        }
        for button in [0x0B, 0x0C, 0x6A, 0x80, 0x39, 0x0E, 0x34, 0x35] {
            let function = [1, 6, 1, button, 0, 0, 0, 0, 0, 0];
            insert(MOUSE_ADDRESS, 0x02, 0x0C, button, function);
        }

        FakeMouseLink(Arc::new(Mutex::new(FakeMouseState {
            is_gone: false,
            is_on_cable: false,
            is_refusing: false,
            is_mouse_asleep: false,
            is_charging: false,
            battery_level: 0xFF,
            lost_answers: 0,
            side_plate: 3,
            slots: [NAGA_SLOT, EMPTY_SLOT],
            settings,
            memory: [
                (DPI, vec![0x03, 0x20, 0x03, 0x20, 0, 0]),
                (DPI_STAGES, vec![1, 1, 0, 0x03, 0x20, 0x03, 0x20, 0, 0]),
                (POLLING_RATE, vec![8]),
                (SCROLL_MODE, vec![0]),
                (SCROLL_ACCELERATION, vec![0]),
                (SMART_REEL, vec![0]),
                (SLEEP_AFTER, vec![0x01, 0x2C]),
                (LOW_BATTERY, vec![0x0D]),
                (LIFT_UNLOCK, vec![4, 0]),
                (LIFT_MODE, vec![4, 1, 1]),
                (LIFT_DISTANCES, vec![4, 1, 0x0C, 0x0B, 0, 0, 0, 0, 0]),
            ]
            .map(|(command, value)| (command, [value.clone(), value]))
            .into(),
            next_scroll_mode: None,
            refused: HashSet::new(),
            ignored: HashSet::new(),
            writes: Vec::new(),
            commands: Vec::new(),
            answer: RazerReport::new(),
        })))
    }

    /// There the mouse refuses to tell its polling rate, and it shows no colour while it charges. The
    /// latter was only seen with a full battery.
    pub fn on_cable() -> Self {
        let link = Self::new();
        link.state().is_on_cable = true;
        link
    }

    /// The same mouse on its cable, with what it has stored until now.
    pub fn moved_to_cable(&self) -> Self {
        let link = Self::on_cable();
        link.state().memory = self.state().memory.clone();
        link.wake();
        link
    }

    /// A dock that no mouse is paired to.
    pub fn without_mouse() -> Self {
        let link = Self::new();
        {
            let mut state = link.state();
            state.slots = [EMPTY_SLOT; 2];
            state.is_mouse_asleep = true;
        }
        link
    }

    pub fn unplug(&self) {
        self.state().is_gone = true;
    }

    /// Refuses every command from now on.
    pub fn refuse(&self) {
        self.state().is_refusing = true;
    }

    /// The next commands have no effect and get no answer.
    pub fn lose_answers(&self, count: u32) {
        self.state().lost_answers = count;
    }

    pub fn fall_asleep(&self) {
        let mut state = self.state();
        state.is_mouse_asleep = true;
        state.slots[0][0] = 0;
    }

    /// The live settings of the mouse are gone then.
    pub fn wake(&self) {
        let mut state = self.state();
        state.is_mouse_asleep = false;
        state.slots[0] = NAGA_SLOT;
        state.forget_live(|setting| setting.address == MOUSE_ADDRESS);
        for [live, stored] in state.memory.values_mut() {
            live.clone_from(stored);
        }
        state.memory.insert(LIFT_UNLOCK, [vec![4, 0], vec![4, 0]]);
    }

    /// On the dock, both show the charge as a colour.
    pub fn charge(&self) {
        let mut state = self.state();
        state.is_charging = true;
        if state.is_on_cable {
            return;
        }
        for (setting, values) in &mut state.settings {
            if (setting.class, setting.id) == (0x0F, 0x02) {
                values.live = CHARGE_COLOR;
            }
        }
    }

    pub fn end_charging(&self) {
        let mut state = self.state();
        state.is_charging = false;
        if !state.is_on_cable {
            state.forget_live(|setting| setting.class == 0x0F);
        }
    }

    /// `plate` is the number by which the mouse tells it.
    pub fn fit_side_plate(&self, plate: u8) {
        self.state().side_plate = plate;
    }

    /// The number of the effect that shows, and the brightness.
    pub fn dock_light(&self) -> (u8, u8) {
        self.light(DOCK_ADDRESS, 0x0F, |values| values.live)
    }

    /// That of the logo.
    pub fn mouse_light(&self) -> (u8, u8) {
        self.light(MOUSE_ADDRESS, 0x04, |values| values.live)
    }

    pub fn stored_mouse_light(&self) -> (u8, u8) {
        self.light(MOUSE_ADDRESS, 0x04, |values| values.stored)
    }

    fn light(&self, address: u8, part: u8, store: fn(&FakeValues) -> [u8; 10]) -> (u8, u8) {
        let state = self.state();
        let value = |id| {
            let setting = FakeSetting {
                address,
                class: 0x0F,
                id,
                part,
            };
            store(&state.settings[&setting])[0]
        };
        (value(0x02), value(0x04))
    }

    /// Without a notice. 255 is full.
    pub fn set_battery(&self, level: u8) {
        self.state().battery_level = level;
    }

    /// The numbers of the buttons that do not do what the mouse has stored.
    pub fn changed_buttons(&self) -> Vec<u8> {
        let state = self.state();
        let mut buttons: Vec<u8> = state
            .settings
            .iter()
            .filter(|(setting, values)| {
                setting.class == 0x02 && values.live[1..] != values.stored[1..]
            })
            .map(|(setting, _)| setting.part)
            .collect();
        buttons.sort();
        buttons
    }

    /// The write commands of the settings that the mouse has not stored as before.
    pub fn changed_stored(&self) -> Vec<(u8, u8)> {
        let new = Self::new();
        let (state, new) = (self.state(), new.state());
        let memory = state.memory.iter();
        memory
            .filter(|(command, [_, stored])| *stored != new.memory[*command][1])
            .map(|(command, _)| *command)
            .collect()
    }

    pub fn has_stored_settings(&self) -> bool {
        let has_memory = self.changed_stored().is_empty();
        let new = Self::new();
        let (state, new) = (self.state(), new.state());
        has_memory
            && state
                .settings
                .iter()
                .all(|(setting, values)| values.stored == new.settings[setting].stored)
    }

    /// Refuses this one from now on.
    pub fn refuse_command(&self, command: (u8, u8)) {
        self.state().refused.insert(command);
    }

    /// Says that this one is done from now on, but does not do it.
    pub fn ignore_command(&self, command: (u8, u8)) {
        self.state().ignored.insert(command);
    }

    pub fn live(&self, command: (u8, u8)) -> Vec<u8> {
        self.state().memory[&command][0].clone()
    }

    pub fn stored(&self, command: (u8, u8)) -> Vec<u8> {
        self.state().memory[&command][1].clone()
    }

    /// Every command that is not a read, oldest first.
    pub fn writes(&self) -> Vec<RazerReport> {
        self.state().writes.clone()
    }

    /// The class and the number of every command since the last call, oldest first.
    pub fn take_commands(&self) -> Vec<(u8, u8)> {
        std::mem::take(&mut self.state().commands)
    }

    fn state(&self) -> MutexGuard<'_, FakeMouseState> {
        self.0.lock().expect("another test thread panicked")
    }
}

impl Default for FakeMouseLink {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeMouseState {
    fn forget_live(&mut self, is_lost: impl Fn(&FakeSetting) -> bool) {
        for (setting, values) in &mut self.settings {
            if is_lost(setting) {
                values.live = values.stored;
            }
        }
    }

    fn use_memory(&mut self, report: &RazerReport, answer: &mut RazerReport) {
        let command = (report.command_class, report.command_id & !READ_BIT);
        let is_write = report.command_id & READ_BIT == 0;
        let has_store = ![SLEEP_AFTER, LOW_BATTERY].contains(&command);
        let is_stored = !has_store || report.arguments[0] == 1;
        let start = usize::from(has_store);
        let mut value = report.arguments[start..usize::from(report.data_size)].to_vec();
        if is_write && command == LIFT_DISTANCES {
            // Read back behind the height, which this does not change.
            value.insert(1, self.memory[&LIFT_DISTANCES][1][1]);
            value.pop();
        }
        if is_write && command == LIFT_UNLOCK && value[1] == 0 {
            self.memory
                .insert(LIFT_MODE, [vec![4, 1, 2], vec![4, 1, 2]]);
        }
        let [live, stored] = self.memory.get_mut(&command).expect("looked up before");
        if is_write {
            // It has no live value of its own for the scroll mode and the sensor.
            let is_single = command == SCROLL_MODE || command.0 == LIFT_MODE.0;
            for (is_meant, place) in [(!is_stored, live), (is_stored, stored)] {
                if is_meant || !has_store || is_single {
                    place.clone_from(&value);
                }
            }
            return;
        }

        let mut value = match is_stored {
            true => stored.clone(),
            false => live.clone(),
        };
        if command == DPI_STAGES {
            // Written from 0, but read from 1.
            let count = usize::from(value[1]);
            for stage in value[2..].chunks_mut(7).take(count) {
                stage[0] += 1;
            }
        }
        answer.arguments[start..start + value.len()].copy_from_slice(&value);
    }

    fn execute(&mut self, report: &RazerReport, answer: &mut RazerReport) {
        let command = (report.command_class, report.command_id & !READ_BIT);
        let is_write = report.command_id & READ_BIT == 0;
        if command == SCROLL_MODE && is_write {
            self.next_scroll_mode = Some(report.clone());
            return;
        }
        if self.memory.contains_key(&command) {
            self.use_memory(report, answer);
            if command == SCROLL_MODE
                && let Some(write) = self.next_scroll_mode.take()
            {
                self.use_memory(&write, answer);
            }
            return;
        }

        let arguments = &report.arguments;
        match (report.command_class, report.command_id) {
            (0x00, 0x87) => answer.arguments[..2].copy_from_slice(&[2, 2]),
            (0x00, 0xB9) => answer.arguments[0] = self.side_plate,
            (0x00, 0xBF) => {
                answer.arguments[0] = 2;
                answer.arguments[1..7].copy_from_slice(self.slots.as_flattened());
            }
            (0x00, 0x41) => self.slots[0] = [0, arguments[1], arguments[2]],
            (0x00, 0x42) => {
                let mouse = [arguments[0], arguments[1]];
                for slot in &mut self.slots {
                    if slot[1..] == mouse {
                        *slot = EMPTY_SLOT;
                    }
                }
            }
            (0x07, 0x80) => answer.arguments[1] = self.battery_level,
            (0x07, 0x84) => answer.arguments[1] = self.is_charging.into(),
            (class @ (0x0F | 0x02), id) => {
                let (store, part) = (arguments[0], arguments[1]);
                let value: [u8; 10] = arguments[2..12].try_into().expect("ten bytes");
                for (setting, values) in &mut self.settings {
                    // A write to the zone 0 is for all zones.
                    let is_meant = setting.address == report.transaction_id & ADDRESS_BITS
                        && (setting.class, setting.id) == (class, id & !READ_BIT)
                        && (setting.part == part || (is_write && class == 0x0F && part == 0));
                    let value_in_store = match store {
                        0 => &mut values.live,
                        _ => &mut values.stored,
                    };
                    match (is_meant, is_write) {
                        (true, true) => *value_in_store = value,
                        (true, false) => {
                            answer.arguments[2..12].copy_from_slice(value_in_store);
                        }
                        (false, _) => {}
                    }
                }
                // A light that is stored also shows, together with the stored other half.
                if is_write && class == 0x0F && store == 1 {
                    let address = report.transaction_id & ADDRESS_BITS;
                    self.forget_live(|setting| (setting.address, setting.class) == (address, 0x0F));
                }
            }
            _ => {}
        }
    }
}

impl ControlNode for FakeMouseLink {
    fn set_feature(&self, report: &RazerReport) -> Result<(), HidError> {
        let mut state = self.state();
        if state.is_gone {
            return Err(HidError::Ioctl {
                operation: "HIDIOCSFEATURE",
                source: Errno::ENODEV,
            });
        }
        if state.lost_answers > 0 {
            state.lost_answers -= 1;
            return Ok(());
        }
        let command = (report.command_class, report.command_id);
        state.commands.push(command);
        if report.command_id & READ_BIT == 0 {
            state.writes.push(report.clone());
        }

        let mut answer = report.clone();
        // The dock itself handles the pairing.
        let is_for_mouse = report.transaction_id & ADDRESS_BITS != DOCK_ADDRESS
            && !matches!(
                (report.command_class, report.command_id),
                (0x00, 0x41..=0x46)
            );
        let command = (report.command_class, report.command_id);
        let is_unknown_here = state.is_on_cable && command == READ_POLLING_RATE;
        let is_locked = command == LIFT_DISTANCES && state.memory[&LIFT_UNLOCK][0][1] == 0;
        let status = if state.is_refusing || is_unknown_here || state.refused.contains(&command) {
            Status::NotSupported
        } else if is_for_mouse && state.is_mouse_asleep {
            Status::Timeout
        } else if is_locked {
            Status::Failure
        } else if state.ignored.contains(&command) {
            Status::Successful
        } else {
            state.execute(report, &mut answer);
            Status::Successful
        };
        answer.status = status as u8;
        state.answer = answer;
        Ok(())
    }

    fn get_feature(&self) -> Result<RazerReport, HidError> {
        Ok(self.state().answer.clone())
    }
}
