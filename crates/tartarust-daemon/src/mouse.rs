//! The Naga V3 Pro behind one link. Asleep it answers nothing, and after that all its live settings are
//! gone.

use std::collections::{BTreeSet, VecDeque};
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
/// After that, for a mouse that has to be there.
const LONG_RETRY_PAUSE: Duration = Duration::from_secs(10);
/// So many buttons may fail before the end of the link stops giving them back.
const MOST_FAILURES: usize = 3;
/// The mouse confirms a new scroll mode about 25 ms before it can be read.
const SETTLE_TIME: Duration = Duration::from_millis(300);
const SETTLE_PAUSE: Duration = Duration::from_millis(10);
/// The mouse may not tell when its battery falls. This is longer than the longest time until it sleeps,
/// so that asking cannot keep it awake.
const BATTERY_PAUSE: Duration = Duration::from_secs(20 * 60);

/// What can wait until the buttons and the light are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Question {
    Dpi,
    Stored(StoredKind),
    StoredLight,
    Firmware,
    /// An earlier daemon may have been killed.
    LeftoverButton(SpecialButton),
    LeftoverLight,
}

pub struct MousePart {
    address: Address,
    is_on_dock: bool,
    /// Its cable is plugged in, or the dock says that it is linked. Such a mouse has to answer, while any
    /// other one may sleep, and must not be woken by questions.
    pub is_near: bool,
    pub is_online: bool,
    pub state: MouseState,
    light: LightWriter,
    wanted_buttons: BTreeSet<SpecialButton>,
    /// Those that send a key now.
    written_buttons: BTreeSet<SpecialButton>,
    /// Before that, a key of a special button would reach the focused window.
    pub are_keys_grabbed: bool,
    has_been_online: bool,
    questions: VecDeque<Question>,
    /// When to ask again, and until when that is often.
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
            is_near: false,
            is_online: false,
            state: MouseState::default(),
            light,
            wanted_buttons: wishes.buttons.clone(),
            written_buttons: BTreeSet::new(),
            are_keys_grabbed,
            has_been_online: false,
            questions: VecDeque::new(),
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
            self.make_contact(control);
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
        self.make_contact(control);
    }

    /// As if the first seconds after a wake were over.
    #[cfg(test)]
    pub fn end_wake_time(&mut self) {
        self.waking = self.waking.map(|(next_try, _)| (next_try, Instant::now()));
    }

    pub fn on_link_down(&mut self) {
        self.is_online = false;
        self.questions.clear();
        self.waking = None;
        self.next_battery_read = None;
    }

    /// It is online if it answers. Asks only for what the buttons and the light need, so that both are
    /// written soon.
    fn make_contact<Node: ControlNode>(&mut self, control: &mut MouseControl<Node>) {
        let side_plate = match control.command(naga::get_side_plate(self.address)) {
            Ok(answer) => naga::parse_side_plate(&answer),
            Err(error) => {
                tracing::debug!(%error, "the mouse does not answer");
                let now = Instant::now();
                self.waking = match self.waking {
                    Some((_, until)) if now < until => Some((now + RETRY_PAUSE, until)),
                    _ if self.is_near => Some((now + LONG_RETRY_PAUSE, now)),
                    _ => None,
                };
                return;
            }
        };
        self.waking = None;
        self.is_online = true;
        self.state.side_plate = side_plate;
        self.read_battery(control);

        let stored = StoredKind::ALL.into_iter().map(Question::Stored);
        self.questions = [Question::Dpi].into_iter().chain(stored).collect();
        self.questions.push_back(Question::StoredLight);
        if std::mem::replace(&mut self.has_been_online, true) {
            return;
        }

        // A key that is bound to the next mode or stage has to know the present one.
        let urgent = [
            Question::Dpi,
            Question::Stored(StoredKind::DpiStages),
            Question::Stored(StoredKind::ScrollMode),
        ];
        self.questions.retain(|question| !urgent.contains(question));
        for question in urgent {
            if let Err(error) = self.ask(question, control) {
                tracing::debug!(%error, ?question, "the mouse does not answer");
                self.questions.push_front(question);
            }
        }
        self.questions.push_back(Question::Firmware);
        let buttons = SpecialButton::all().map(Question::LeftoverButton);
        self.questions.extend(buttons);
        self.questions.push_back(Question::LeftoverLight);
    }

    fn ask<Node: ControlNode>(
        &mut self,
        question: Question,
        control: &mut MouseControl<Node>,
    ) -> Result<(), HidError> {
        match question {
            Question::Dpi => {
                let answer = control.command(stored::get_dpi(self.address))?;
                self.state.dpi = Some(stored::parse_dpi(&answer));
            }
            Question::Stored(kind) => {
                let outcome = control.command(kind.get(self.address));
                self.state.stored.retain(|known| known.kind() != kind);
                self.state.stored.extend(kind.parse(&outcome?));
            }
            Question::StoredLight => self.state.stored_light = self.light.read_stored(control),
            Question::Firmware => {
                let answer = control.command(mouse_link::get_firmware_version(self.address))?;
                self.state.firmware = Some(device::parse_firmware_version(&answer).to_string());
            }
            Question::LeftoverButton(button) => {
                if self.wanted_buttons.contains(&button) || self.written_buttons.contains(&button) {
                    return Ok(());
                }
                let live = control.command(button.get_function(self.address, Store::Live))?;
                let stored = control.command(button.get_function(self.address, Store::Stored))?;
                if !SpecialButton::is_same_function(&live, &stored) {
                    self.written_buttons.insert(button);
                }
            }
            // The charge has replaced them already.
            Question::LeftoverLight if self.shows_charge() => {}
            Question::LeftoverLight => self.light.look_for_leftovers(control),
        }
        Ok(())
    }

    /// Asks one question. `None` if there is none.
    pub fn ask_next<Node: ControlNode>(
        &mut self,
        control: &mut MouseControl<Node>,
    ) -> Option<Result<(), HidError>> {
        if !self.is_online {
            return None;
        }
        let question = self.questions.pop_front()?;
        let outcome = self.ask(question, control);
        // Over its cable, the mouse refuses to tell its polling rate.
        if outcome.as_ref().is_err_and(|error| !error.is_rejection()) {
            self.questions.push_front(question);
        }
        Some(outcome)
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

    /// Lets every button do again what it does by itself, for the end of the link.
    pub fn give_back_buttons<Node: ControlNode>(&mut self, control: &mut MouseControl<Node>) {
        if !self.is_online {
            return;
        }
        let mut failures = 0;
        for button in self.written_buttons.clone() {
            if let Err(error) = self.give_back_button(button, control) {
                tracing::warn!(%error, ?button, "cannot give a button back to the mouse");
                failures += 1;
                if failures == MOST_FAILURES {
                    return;
                }
            }
        }
    }

    fn give_back_button<Node: ControlNode>(
        &mut self,
        button: SpecialButton,
        control: &mut MouseControl<Node>,
    ) -> Result<(), HidError> {
        let stored = control.command(button.get_function(self.address, Store::Stored));
        let outcome =
            stored.and_then(|stored| control.command(button.set_function(self.address, &stored)));
        if is_settled(&outcome) {
            self.written_buttons.remove(&button);
        }
        outcome.map(drop)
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
        let outcome = self.give_back_button(button, control);
        Some(outcome.map(|()| Written::ButtonGivenBack(special_key(button))))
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
