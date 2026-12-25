//! The Naga V3 Pro behind one link. Asleep it answers nothing, and after that all its live settings are
//! gone.

use std::collections::BTreeSet;
use std::thread;
use std::time::{Duration, Instant};

use evdev::KeyCode;

use tartarust_hid::{ControlNode, HidError, MouseControl};
use tartarust_ipc::{DeviceAction, MouseState, Refusal, StoreFailure};
use tartarust_protocol::mouse_link::{self, Address, Store};
use tartarust_protocol::naga::{self, SpecialButton};
use tartarust_protocol::stored::{self, ScrollMode, StoredKind, StoredSetting};
use tartarust_protocol::{RazerReport, device};

use crate::controls::special_key;
use crate::live_light::LightWriter;
use crate::mouse_link::NagaWishes;

/// A mouse that has just woken takes up to a second to answer.
const RETRY_PAUSE: Duration = Duration::from_millis(100);
const WAKE_TIME: Duration = Duration::from_secs(3);
/// The mouse confirms a new scroll mode about 25 ms before it can be read.
const SETTLE_TIME: Duration = Duration::from_millis(300);
const SETTLE_PAUSE: Duration = Duration::from_millis(10);
/// The mouse may not tell when its battery falls. This is longer than the longest time until it sleeps,
/// so that asking cannot keep it awake.
const BATTERY_PAUSE: Duration = Duration::from_secs(20 * 60);

pub struct MousePart {
    address: Address,
    is_on_dock: bool,
    pub is_online: bool,
    pub state: MouseState,
    light: LightWriter,
    wanted_buttons: BTreeSet<SpecialButton>,
    /// Those that send a key now.
    written_buttons: BTreeSet<SpecialButton>,
    /// Before that, a key of a special button would reach the focused window.
    pub are_keys_grabbed: bool,
    has_been_online: bool,
    /// When to ask again, and until when.
    waking: Option<(Instant, Instant)>,
    next_battery_read: Option<Instant>,
}

impl MousePart {
    pub fn new(
        address: Address,
        is_on_dock: bool,
        wishes: &NagaWishes,
        are_keys_grabbed: bool,
    ) -> Self {
        let mut light = LightWriter::new(address, &mouse_link::mouse_zones(address));
        light.want(wishes.light.clone());
        MousePart {
            address,
            is_on_dock,
            is_online: false,
            state: MouseState::default(),
            light,
            wanted_buttons: wishes.buttons.clone(),
            written_buttons: BTreeSet::new(),
            are_keys_grabbed,
            has_been_online: false,
            waking: None,
            next_battery_read: None,
        }
    }

    /// While it charges on the dock, both show that as a colour, which no light may replace. On its cable
    /// the mouse says that it charges, too, but shows its usual light.
    pub fn shows_charge(&self) -> bool {
        self.is_on_dock && self.is_online && self.state.is_charging
    }

    /// [`MousePart::run_due`] has to be called then.
    pub fn deadline(&self) -> Option<Instant> {
        let next_try = self.waking.map(|(next_try, _)| next_try);
        next_try.into_iter().chain(self.next_battery_read).min()
    }

    pub fn run_due<Node: ControlNode>(&mut self, now: Instant, control: &mut MouseControl<Node>) {
        if self.waking.is_some_and(|(next_try, _)| next_try <= now) {
            self.ask(control);
        } else if self.next_battery_read.is_some_and(|due| due <= now) {
            self.read_battery(control);
        }
    }

    pub fn want(&mut self, wishes: &NagaWishes) {
        self.light.want(wishes.light.clone());
        self.wanted_buttons = wishes.buttons.clone();
    }

    /// Its live settings are the stored ones again.
    pub fn on_link_up<Node: ControlNode>(&mut self, control: &mut MouseControl<Node>) {
        self.is_online = false;
        self.written_buttons.clear();
        self.light.on_live_light_lost();
        self.waking = Some((Instant::now(), Instant::now() + WAKE_TIME));
        self.ask(control);
    }

    pub fn on_link_down(&mut self) {
        self.is_online = false;
        self.waking = None;
        self.next_battery_read = None;
    }

    /// Asks for everything that the mouse has to tell. It is online if it answers.
    pub fn ask<Node: ControlNode>(&mut self, control: &mut MouseControl<Node>) {
        let side_plate = match control.command(naga::get_side_plate(self.address)) {
            Ok(answer) => naga::parse_side_plate(&answer),
            Err(error) => {
                tracing::debug!(%error, "the mouse does not answer");
                let now = Instant::now();
                self.waking = self
                    .waking
                    .filter(|(_, until)| now < *until)
                    .map(|(_, until)| (now + RETRY_PAUSE, until));
                return;
            }
        };
        self.waking = None;
        self.is_online = true;
        self.state.side_plate = side_plate;
        self.read_battery(control);
        let firmware = control.command(mouse_link::get_firmware_version(self.address));
        self.state.firmware = firmware
            .ok()
            .map(|answer| device::parse_firmware_version(&answer).to_string());

        if let Ok(answer) = control.command(stored::get_dpi(self.address)) {
            self.state.dpi = Some(stored::parse_dpi(&answer));
        }
        self.state.stored = StoredKind::ALL
            .into_iter()
            .filter_map(|kind| self.read_stored(kind, control))
            .collect();
        self.state.stored_light = self.light.read_stored(control);

        if !std::mem::replace(&mut self.has_been_online, true) {
            self.look_for_leftovers(control);
        }
    }

    fn read_stored<Node: ControlNode>(
        &self,
        kind: StoredKind,
        control: &mut MouseControl<Node>,
    ) -> Option<StoredSetting> {
        kind.parse(&control.command(kind.get(self.address)).ok()?)
    }

    /// Writes it into the mouse and reads it back.
    pub fn store<Node: ControlNode>(
        &mut self,
        setting: &StoredSetting,
        control: &mut MouseControl<Node>,
    ) -> Result<(), StoreFailure> {
        if !self.is_online {
            return Err(StoreFailure::NotOnline);
        }
        for report in setting.store(self.address) {
            if let Err(error) = control.command(report) {
                tracing::warn!(%error, ?setting, "the mouse did not take a setting");
                return Err(match error.is_rejection() {
                    true => StoreFailure::Refused,
                    false => StoreFailure::NotOnline,
                });
            }
        }

        let kind = setting.kind();
        let mut stored = self.read_stored(kind, control);
        let give_up = Instant::now() + SETTLE_TIME;
        while stored.as_ref() != Some(setting) && Instant::now() < give_up {
            thread::sleep(SETTLE_PAUSE);
            stored = self.read_stored(kind, control);
        }

        self.state.stored.retain(|known| known.kind() != kind);
        self.state.stored.extend(stored.clone());
        if let StoredSetting::DpiStages { active, stages } = setting {
            self.state.dpi = stages.get(usize::from(*active) - 1).copied();
        }
        if stored.as_ref() == Some(setting) {
            return Ok(());
        }
        tracing::warn!(?setting, ?stored, "the mouse kept another value");
        Err(StoreFailure::Refused)
    }

    /// Does what a key of the user is bound to.
    pub fn change<Node: ControlNode>(
        &mut self,
        action: DeviceAction,
        control: &mut MouseControl<Node>,
    ) -> Result<(), Refusal> {
        let mode = match action {
            DeviceAction::SetScrollMode { mode } => mode,
            DeviceAction::NextScrollMode => {
                let mut stored = self.state.stored.iter();
                let current = stored.find_map(|setting| match setting {
                    StoredSetting::ScrollMode { mode } => Some(*mode),
                    _ => None,
                });
                current.map_or(ScrollMode::Tactile, ScrollMode::next)
            }
            DeviceAction::NextDpiStage | DeviceAction::DpiStageUp | DeviceAction::DpiStageDown => {
                let stages = self.dpi_stages();
                let in_use = stages.iter().position(|dpi| Some(*dpi) == self.state.dpi);
                let index = in_use.unwrap_or(0);
                let last = stages.len().saturating_sub(1);
                let index = match action {
                    DeviceAction::DpiStageDown => index.saturating_sub(1),
                    DeviceAction::NextDpiStage if index == last => 0,
                    _ => (index + 1).min(last),
                };
                return self.select_dpi_stage(index as u8 + 1, control);
            }
        };

        if !self.is_online {
            return Err(Refusal::MouseNotOnline);
        }
        for report in (StoredSetting::ScrollMode { mode }).store(self.address) {
            if let Err(error) = control.command(report) {
                tracing::warn!(%error, ?mode, "the mouse did not take a scroll mode");
                return Err(Refusal::MouseNotOnline);
            }
        }
        // The next press may come before the mouse tells it.
        self.on_scroll_mode(mode);
        Ok(())
    }

    fn dpi_stages(&self) -> Vec<u16> {
        let mut stored = self.state.stored.iter();
        let stages = stored.find_map(|setting| match setting {
            StoredSetting::DpiStages { stages, .. } => Some(stages.clone()),
            _ => None,
        });
        stages.unwrap_or_default()
    }

    /// Until the mouse sleeps.
    pub fn select_dpi_stage<Node: ControlNode>(
        &mut self,
        stage: u8,
        control: &mut MouseControl<Node>,
    ) -> Result<(), Refusal> {
        if !self.is_online {
            return Err(Refusal::MouseNotOnline);
        }
        let stages = self.dpi_stages();
        if !(1..=stages.len()).contains(&usize::from(stage)) {
            return Err(Refusal::NoSuchDpiStage);
        }

        for report in stored::select_dpi_stage(self.address, stage, &stages) {
            if let Err(error) = control.command(report) {
                tracing::warn!(%error, stage, "the mouse did not take a DPI stage");
                return Err(Refusal::MouseNotOnline);
            }
        }
        self.state.dpi = Some(stages[usize::from(stage) - 1]);
        Ok(())
    }

    /// The user has pressed a button for it, and the mouse has stored the mode.
    pub fn on_scroll_mode(&mut self, mode: ScrollMode) {
        let stored = &mut self.state.stored;
        stored.retain(|known| known.kind() != StoredKind::ScrollMode);
        stored.push(StoredSetting::ScrollMode { mode });
    }

    pub fn read_battery<Node: ControlNode>(&mut self, control: &mut MouseControl<Node>) {
        self.next_battery_read = Some(Instant::now() + BATTERY_PAUSE);
        if let Ok(answer) = control.command(naga::get_battery(self.address)) {
            self.state.battery_percent = Some(naga::parse_battery_percent(&answer));
        }
        if let Ok(answer) = control.command(mouse_link::get_charging(self.address)) {
            self.state.is_charging = mouse_link::parse_charging(&answer);
        }
    }

    /// The mouse showed its charge until now.
    pub fn on_charging_ended(&mut self) {
        self.light.on_live_light_lost();
    }

    /// An earlier daemon may have been killed.
    fn look_for_leftovers<Node: ControlNode>(&mut self, control: &mut MouseControl<Node>) {
        for button in SpecialButton::all() {
            let mut read = |store| control.command(button.get_function(self.address, store));
            if let (Ok(live), Ok(stored)) = (read(Store::Live), read(Store::Stored))
                && !SpecialButton::is_same_function(&live, &stored)
            {
                self.written_buttons.insert(button);
            }
        }
        // The charge has replaced them already.
        if !self.shows_charge() {
            self.light.look_for_leftovers(control);
        }
    }

    /// Lets every button do again what it does by itself.
    pub fn give_back_buttons<Node: ControlNode>(&mut self, control: &mut MouseControl<Node>) {
        self.are_keys_grabbed = false;
        while let Some(Ok(_)) = self.write_next_button(control) {}
    }

    /// Writes one setting. `None` if there is nothing to write.
    pub fn write_next<Node: ControlNode>(
        &mut self,
        control: &mut MouseControl<Node>,
    ) -> Option<Result<Written, HidError>> {
        if !self.is_online {
            return None;
        }
        self.write_next_button(control).or_else(|| {
            if self.shows_charge() {
                return None;
            }
            let written = self.light.write_next(control)?;
            Some(written.map(|()| Written::Light))
        })
    }

    fn write_next_button<Node: ControlNode>(
        &mut self,
        control: &mut MouseControl<Node>,
    ) -> Option<Result<Written, HidError>> {
        if !self.is_online {
            return None;
        }
        let no_buttons = BTreeSet::new();
        let sending = match self.are_keys_grabbed {
            true => &self.wanted_buttons,
            false => &no_buttons,
        };
        if let Some(button) = sending.difference(&self.written_buttons).next().copied() {
            let outcome = control.command(button.send_key(self.address));
            if is_settled(&outcome) {
                self.written_buttons.insert(button);
            }
            return Some(outcome.map(|_| Written::Button));
        }

        let button = *self.written_buttons.difference(sending).next()?;
        let stored = control.command(button.get_function(self.address, Store::Stored));
        let outcome =
            stored.and_then(|stored| control.command(button.set_function(self.address, &stored)));
        if is_settled(&outcome) {
            self.written_buttons.remove(&button);
        }
        Some(outcome.map(|_| Written::ButtonGivenBack(special_key(button))))
    }
}

/// What the device has refused is not tried again.
fn is_settled(outcome: &Result<RazerReport, HidError>) -> bool {
    match outcome {
        Ok(_) => true,
        Err(error) => error.is_rejection(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    Light,
    Button,
    /// If it was held, the mouse does not tell its release any more.
    ButtonGivenBack(KeyCode),
}
