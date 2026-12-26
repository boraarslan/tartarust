//! Decides what the keypad does: which profile is active, what its keys type and how it lights up.

use std::collections::BTreeMap;
use std::time::Instant;

use tartarust_ipc::config::{Config, InputMode};
use tartarust_ipc::model::{BindAction, DeviceAction, Profile};
use tartarust_ipc::names::ProfileName;
use tartarust_ipc::{
    DaemonState, DockState, Edit, Effect, FocusState, KeypadPresence, KeypadState, LiveLight,
    LiveLightTarget, MouseLink, MouseState, NagaPresence, NagaState, Problem, ProfileChange,
    Refusal, RemappedDevice, StoreFailure, StoredSetting, UnsavedPart, WaitingSetting,
};
use tartarust_protocol::control::{ControlId, GridKey};
use tartarust_protocol::naga::SpecialButton;
use tartarust_protocol::stored::StoredKind;

use crate::actuator::ActuationUpdate;
use crate::battery::BatteryWatch;
use crate::controls::{ControlEvent, LinkKind};
use crate::device::DeviceCommand;
use crate::input_thread::InputMessage;
use crate::key_delay::KeyDelayHistogram;
use crate::key_machine::{Frame, KeyCommand, KeyMachine, KeyOutcome, Keymap};
use crate::link::AnalogLink;
use crate::live_light::WantedLight;
use crate::mouse::WheelChange;
use crate::mouse_link::{LinkEvent, MouseReport, NagaWishes, Wishes};
use crate::selection::ProfileSelection;
use crate::settings::SettingsStore;
use crate::state::UnsavedEdits;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    DeviceCommand(DeviceCommand),
    LaunchProgram(Vec<String>),
    ChangeWheel(WheelChange),
}

#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub frames: Vec<Frame>,
    pub commands: Vec<Command>,
    /// Another profile or DPI stage may be active.
    pub has_new_state: bool,
}

struct ActiveProfile {
    selection: ProfileSelection,
    /// What `selection` led to last.
    name: ProfileName,
}

impl ActiveProfile {
    fn new(device: RemappedDevice, config: &Config) -> Self {
        ActiveProfile {
            selection: ProfileSelection::new(device, config),
            name: config.default_profile(device).clone(),
        }
    }

    fn rename(&mut self, name: &ProfileName, new_name: &ProfileName) {
        self.selection.rename(name, new_name);
        if self.name == *name {
            self.name = new_name.clone();
        }
    }

    /// Has to be called after every change of the settings, the focus or the choice. Returns whether
    /// another profile is active now.
    fn follow_selection(&mut self, config: &Config) -> bool {
        self.selection.forget_deleted(config);
        let name = self.selection.active_profile(config);
        let has_switched = name != self.name;
        self.name = name;
        has_switched
    }
}

/// A stage that the user has picked for now. By its number, because two can have the same DPI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PickedStage {
    index: usize,
    dpi: u16,
}

/// What is wrong with a link to the mouse, as long as it is.
enum LinkTrouble {
    Unusable(String),
    NoButtons(String),
}

pub struct Engine {
    pub settings: SettingsStore,
    keys: KeyMachine,
    keypad_profile: ActiveProfile,
    naga_profile: ActiveProfile,

    keypad: KeypadState,
    analog_link: Option<AnalogLink>,
    dock: Option<DockState>,
    /// The links through which the mouse is known, awake or not.
    mice: BTreeMap<MouseLink, MouseReport>,
    link_troubles: BTreeMap<MouseLink, LinkTrouble>,
    last_mouse: Option<MouseState>,
    battery: BatteryWatch,
    /// For the next save.
    waiting: Vec<WaitingSetting>,
    /// The last save could not store the light.
    is_light_waiting: bool,
    /// Kept here and not by a link, so that it stays when the mouse goes from one to another.
    picked_stage: Option<PickedStage>,
    /// See [`WantedLight::picks`].
    dock_light_picks: u32,
    naga_light_picks: u32,
    problems: Vec<Problem>,
    pub key_delays: KeyDelayHistogram,
}

impl Engine {
    pub fn new(config: Config) -> Self {
        Engine {
            keypad_profile: ActiveProfile::new(RemappedDevice::Tartarus, &config),
            naga_profile: ActiveProfile::new(RemappedDevice::Naga, &config),
            settings: SettingsStore::new(config),
            keys: KeyMachine::default(),
            keypad: KeypadState::default(),
            analog_link: None,
            dock: None,
            mice: BTreeMap::new(),
            link_troubles: BTreeMap::new(),
            last_mouse: None,
            battery: BatteryWatch::default(),
            waiting: Vec::new(),
            is_light_waiting: false,
            picked_stage: None,
            dock_light_picks: 0,
            naga_light_picks: 0,
            problems: Vec::new(),
            key_delays: KeyDelayHistogram::default(),
        }
    }

    /// Starts with edits that an earlier daemon had not saved.
    pub fn with_edits(edits: UnsavedEdits, saved: Config) -> Self {
        let mut engine = Engine::new(edits.live);
        engine.settings.mark_saved(saved);
        let waiting = edits.waiting.into_iter();
        let waiting = waiting.map(|setting| WaitingSetting {
            setting,
            failure: None,
        });
        engine.waiting = waiting.collect();
        engine
    }

    pub fn attach(
        &mut self,
        firmware: Option<String>,
        serial: Option<String>,
        analog: Option<AnalogLink>,
    ) {
        self.keypad = KeypadState {
            presence: KeypadPresence::Attached,
            firmware,
            serial,
            has_pressure: false,
        };
        self.solve(|problem| matches!(problem, Problem::KeypadUnusable { .. }));
        self.analog_link = analog;
        self.send_actuation_points(None);
    }

    pub fn on_key_held(&mut self) {
        self.keypad.presence = KeypadPresence::KeyHeld;
    }

    /// The grid sends normal keys from now on.
    pub fn on_pressure_lost(&mut self) {
        self.analog_link = None;
    }

    /// No key-up will arrive from the keypad any more, so its keys go up.
    pub fn detach(&mut self) -> Frame {
        self.keypad = KeypadState::default();
        self.analog_link = None;
        self.keys.release_link(LinkKind::Keypad)
    }

    /// Returns the releases of what the link held if it is gone.
    pub fn on_mouse_link(&mut self, link: MouseLink, event: LinkEvent) -> Frame {
        match event {
            LinkEvent::Attached(_) | LinkEvent::ButtonsWork => {
                self.link_troubles.remove(&link);
            }
            LinkEvent::Unusable { reason } => {
                self.link_troubles
                    .insert(link, LinkTrouble::Unusable(reason));
            }
            LinkEvent::ButtonsUnusable { reason } => {
                self.link_troubles
                    .insert(link, LinkTrouble::NoButtons(reason));
            }
            LinkEvent::ButtonsLost => return self.keys.release_link(LinkKind::Mouse(link)),
            LinkEvent::Dock(state) => self.dock = Some(state),
            LinkEvent::Mouse(Some(report)) => {
                if report.is_online {
                    self.follow_scroll_mode(&report.state);
                    self.last_mouse = Some(report.state.clone());
                    self.follow_dpi_stages();
                }
                self.mice.insert(link, report);
            }
            LinkEvent::Mouse(None) => {
                self.mice.remove(&link);
            }
            LinkEvent::DpiPicked(dpi) => {
                let (_, stages) = self.dpi_stages();
                let index = stages.iter().position(|stage| *stage == dpi);
                if let Some(index) = index
                    && self.picked_stage.is_none_or(|picked| picked.dpi != dpi)
                {
                    self.picked_stage = Some(PickedStage { index, dpi });
                }
            }
            LinkEvent::Detached => {
                self.link_troubles.remove(&link);
                self.mice.remove(&link);
                if link == MouseLink::Dock {
                    self.dock = None;
                }
                return self.keys.release_link(LinkKind::Mouse(link));
            }
        }
        Frame::new()
    }

    /// A key or the mouse's own button has set another scroll mode since the last report. That is newer
    /// than one that waits for a save.
    fn follow_scroll_mode(&mut self, reported: &MouseState) {
        let is_scroll_mode = |setting: &&StoredSetting| setting.kind() == StoredKind::ScrollMode;
        let known = self.last_mouse.as_ref();
        let known = known.and_then(|mouse| mouse.stored.iter().find(is_scroll_mode));
        let reported = reported.stored.iter().find(is_scroll_mode);
        if known.is_some() && reported.is_some() && known != reported {
            self.waiting
                .retain(|waiting| waiting.setting.kind() != StoredKind::ScrollMode);
        }
    }

    /// The index of the one that the mouse starts with, and all of them.
    fn dpi_stages(&self) -> (usize, &[u16]) {
        let mouse = self.last_mouse.as_ref();
        let mut stored = mouse.into_iter().flat_map(|mouse| &mouse.stored);
        let stages = stored.find_map(|setting| match setting {
            StoredSetting::DpiStages { active, stages } => {
                Some((usize::from(*active).saturating_sub(1), &stages[..]))
            }
            _ => None,
        });
        stages.unwrap_or_default()
    }

    /// After a change of the stages, the picked one is the one that has its DPI.
    fn follow_dpi_stages(&mut self) {
        let (_, stages) = self.dpi_stages();
        let Some(picked) = self.picked_stage else {
            return;
        };
        if stages.is_empty() || stages.get(picked.index) == Some(&picked.dpi) {
            return;
        }
        let index = stages.iter().position(|stage| *stage == picked.dpi);
        self.picked_stage = index.map(|index| PickedStage { index, ..picked });
    }

    /// `stage` counts from 1.
    pub fn select_dpi_stage(&mut self, stage: u8) -> Result<(), Refusal> {
        if self.online_link().is_none() {
            return Err(Refusal::MouseNotOnline);
        }
        let index = usize::from(stage).checked_sub(1);
        let (_, stages) = self.dpi_stages();
        let picked = index.and_then(|index| {
            let dpi = *stages.get(index)?;
            Some(PickedStage { index, dpi })
        });
        self.picked_stage = Some(picked.ok_or(Refusal::NoSuchDpiStage)?);
        Ok(())
    }

    /// Its index, and that of the last one.
    fn stage_in_use(&self) -> (usize, usize) {
        let (start, stages) = self.dpi_stages();
        let in_use = self.last_mouse.as_ref().and_then(|mouse| mouse.dpi);
        // Without a picked one, the mouse may still use one that an earlier daemon has set.
        let current = match self.picked_stage {
            Some(picked) => picked.index,
            None => {
                let in_use = stages.iter().position(|stage| Some(*stage) == in_use);
                in_use.unwrap_or(start)
            }
        };
        (current, stages.len().saturating_sub(1))
    }

    pub fn online_link(&self) -> Option<MouseLink> {
        let mut mice = self.mice.iter();
        let (link, _) = mice.find(|(_, report)| report.is_online)?;
        Some(*link)
    }

    /// The charge of the mouse in percent, if the user has to hear of it now.
    pub fn low_battery_news(&mut self) -> Option<u8> {
        self.online_link()?;
        let mouse = self.last_mouse.as_ref()?;
        let percent = mouse.battery_percent?;
        self.battery
            .is_news(percent, mouse.is_charging)
            .then_some(percent)
    }

    /// Nothing is written into the mouse before the user saves.
    pub fn set_stored(&mut self, setting: StoredSetting) -> Result<(), Refusal> {
        self.settings.check()?;
        if !setting.is_valid() || !self.takes_now(&setting) {
            return Err(Refusal::BadStoredSetting);
        }
        self.waiting
            .retain(|waiting| waiting.setting.kind() != setting.kind());
        let known = self.last_mouse.as_ref().map(|mouse| &mouse.stored);
        if !known.is_some_and(|known| known.contains(&setting)) {
            self.waiting.push(WaitingSetting {
                setting,
                failure: None,
            });
        }
        Ok(())
    }

    /// Whether the mouse takes the setting over its present connection.
    fn takes_now(&self, setting: &StoredSetting) -> bool {
        let StoredSetting::PollingRate { hertz } = setting else {
            return true;
        };
        let rates = self.naga_presence().polling_rates(self.dock.is_some());
        rates.contains(hertz)
    }

    /// Without a polling rate that needs another connection. That one goes on waiting.
    pub fn settings_to_store(&self) -> Vec<StoredSetting> {
        let waiting = self.waiting.iter().map(|waiting| &waiting.setting);
        let settings = waiting.filter(|setting| self.takes_now(setting));
        settings.cloned().collect()
    }

    /// The saved light of the default profile, without what the mouse has stored already. After a wake the
    /// mouse shows its own one, even over a light that the driver has just sent.
    pub fn light_to_store(&self) -> Option<LiveLight> {
        let naga = &self.settings.saved().naga;
        let saved = &naga.profiles[&naga.default_profile].lighting;
        let stored = &self.last_mouse.as_ref()?.stored_light;
        let effect = saved.effect.as_ref().filter(|effect| {
            // The mouse cannot store a frame.
            !matches!(effect, Effect::Custom { .. }) && stored.effect.as_ref() != Some(effect)
        });
        let light = LiveLight {
            effect: effect.cloned(),
            brightness: saved
                .brightness
                .filter(|_| saved.brightness != stored.brightness),
        };
        (!light.is_empty()).then_some(light)
    }

    /// What was written waits no longer, unless the user has changed it again in the meantime.
    pub fn on_stored(
        &mut self,
        results: Vec<(StoredSetting, Result<(), StoreFailure>)>,
        light: Option<Result<(), StoreFailure>>,
    ) -> Result<(), Refusal> {
        self.is_light_waiting = light.is_some_and(|result| result.is_err());
        let mut outcome = match self.is_light_waiting {
            true => Err(Refusal::SettingsWait),
            false => Ok(()),
        };
        for (setting, result) in results {
            match result {
                Ok(()) => {
                    self.waiting.retain(|waiting| waiting.setting != setting);
                    // The next report is no news then.
                    if let Some(mouse) = &mut self.last_mouse {
                        mouse.stored.retain(|known| known.kind() != setting.kind());
                        mouse.stored.push(setting);
                    }
                    self.follow_dpi_stages();
                }
                Err(failure) => {
                    outcome = Err(Refusal::SettingsWait);
                    let mut waiting = self.waiting.iter_mut();
                    if let Some(waiting) = waiting.find(|waiting| waiting.setting == setting) {
                        waiting.failure = Some(failure);
                    }
                }
            }
        }
        outcome
    }

    fn naga_presence(&self) -> NagaPresence {
        match (self.online_link(), self.mice.is_empty()) {
            (Some(link), _) => NagaPresence::Online { link },
            (None, false) => NagaPresence::Asleep,
            (None, true) => NagaPresence::Absent,
        }
    }

    fn naga_state(&self) -> NagaState {
        NagaState {
            active_profile: self.naga_profile.name.clone(),
            presence: self.naga_presence(),
            mouse: self.last_mouse.clone(),
            waiting: self.waiting.clone(),
        }
    }

    /// A special button only sends a key if something is bound to it, in either layer.
    pub fn wishes(&self) -> Wishes {
        let config = self.settings.live();
        let profile = &config.naga.profiles[&self.naga_profile.name];
        let is_bound = |button: &SpecialButton| {
            let control = ControlId::Naga(button.control());
            let layers = [&profile.base, &profile.hypershift];
            layers
                .into_iter()
                .any(|layer| !matches!(layer.get(&control), None | Some(BindAction::Passthrough)))
        };
        Wishes {
            dock: WantedLight {
                light: config.dock.clone(),
                picks: self.dock_light_picks,
            },
            naga: NagaWishes {
                light: WantedLight {
                    light: profile.lighting.clone(),
                    picks: self.naga_light_picks,
                },
                buttons: SpecialButton::all().filter(is_bound).collect(),
                dpi: self.picked_stage.map(|picked| picked.dpi),
            },
        }
    }

    /// Sends those that differ from `previous`.
    fn send_actuation_points(&self, previous: Option<&Profile>) {
        let Some(link) = &self.analog_link else {
            return;
        };
        let current = self.profile();
        for key in GridKey::all() {
            let settings = current.actuation_of(key);
            if previous.is_none_or(|previous| previous.actuation_of(key) != settings) {
                let update = ActuationUpdate { key, settings };
                link.input.send(InputMessage::Actuation(update));
            }
        }
    }

    pub fn active_profile(&self, device: RemappedDevice) -> &ProfileName {
        match device {
            RemappedDevice::Tartarus => &self.keypad_profile.name,
            RemappedDevice::Naga => &self.naga_profile.name,
        }
    }

    fn active_profile_mut(&mut self, device: RemappedDevice) -> &mut ActiveProfile {
        match device {
            RemappedDevice::Tartarus => &mut self.keypad_profile,
            RemappedDevice::Naga => &mut self.naga_profile,
        }
    }

    fn profile(&self) -> &Profile {
        &self.settings.live().tartarus.profiles[&self.keypad_profile.name]
    }

    pub fn active_lighting_command(&self) -> DeviceCommand {
        DeviceCommand::ApplyLighting(self.profile().lighting.clone())
    }

    pub fn on_control(&mut self, event: ControlEvent, now: Instant) -> Outcome {
        let keymap = Keymap::new(
            self.settings.live(),
            &self.keypad_profile.name,
            &self.naga_profile.name,
        );
        let outcome = self.keys.on_control(event, now, keymap);
        self.run_key_commands(outcome)
    }

    /// [`Engine::run_due`] has to be called then.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.keys.next_deadline()
    }

    pub fn run_due(&mut self, now: Instant) -> Outcome {
        let keymap = Keymap::new(
            self.settings.live(),
            &self.keypad_profile.name,
            &self.naga_profile.name,
        );
        let outcome = self.keys.run_due(now, keymap);
        self.run_key_commands(outcome)
    }

    fn run_key_commands(&mut self, outcome: KeyOutcome) -> Outcome {
        let mut commands = Vec::new();
        let mut has_new_state = false;
        for command in outcome.commands {
            match command {
                KeyCommand::SwitchProfile(device, name) => {
                    if self.settings.live().has_profile(device, &name) {
                        has_new_state = true;
                        let device_commands = self.choose_profile(device, &name);
                        commands.extend(device_commands.into_iter().map(Command::DeviceCommand));
                    }
                }
                KeyCommand::LaunchProgram(command_line) => {
                    commands.push(Command::LaunchProgram(command_line));
                }
                KeyCommand::ChangeMouse(action) => {
                    let (current, last) = self.stage_in_use();
                    let index = match action {
                        DeviceAction::NextScrollMode => {
                            commands.push(Command::ChangeWheel(WheelChange::Next));
                            continue;
                        }
                        DeviceAction::SetScrollMode { mode } => {
                            commands.push(Command::ChangeWheel(WheelChange::To(mode)));
                            continue;
                        }
                        DeviceAction::DpiStageDown => current.saturating_sub(1),
                        DeviceAction::NextDpiStage if current >= last => 0,
                        DeviceAction::NextDpiStage | DeviceAction::DpiStageUp => {
                            (current + 1).min(last)
                        }
                    };
                    if let Err(refusal) = self.select_dpi_stage(index as u8 + 1) {
                        tracing::debug!(?action, %refusal, "a key could not change the DPI");
                    }
                    has_new_state = true;
                }
                KeyCommand::ChangeScrollModeLikeButton => {
                    commands.push(Command::ChangeWheel(WheelChange::LikeButton));
                }
            }
        }
        Outcome {
            frames: outcome.frames,
            commands,
            has_new_state,
        }
    }

    fn choose_profile(&mut self, device: RemappedDevice, name: &ProfileName) -> Vec<DeviceCommand> {
        let previous = self.profile().clone();
        let active = match device {
            RemappedDevice::Tartarus => &mut self.keypad_profile,
            RemappedDevice::Naga => &mut self.naga_profile,
        };
        active.selection.choose(name.clone(), self.settings.live());
        self.follow_selections(&previous)
    }

    pub fn on_focus(&mut self, focus: FocusState) -> Vec<DeviceCommand> {
        let previous = self.profile().clone();
        self.keypad_profile.selection.on_focus(focus.clone());
        self.naga_profile.selection.on_focus(focus);
        let device_commands = self.follow_selections(&previous);
        if !device_commands.is_empty() {
            tracing::info!(
                focus = ?self.keypad_profile.selection.focus(),
                profile = %self.keypad_profile.name,
                "the focus has changed the profile"
            );
        }
        device_commands
    }

    /// `previous` is the active profile of the keypad as it was before the change. Its light is only
    /// set if another profile is active now.
    fn follow_selections(&mut self, previous: &Profile) -> Vec<DeviceCommand> {
        let config = self.settings.live();
        self.naga_profile.follow_selection(config);
        let has_switched = self.keypad_profile.follow_selection(config);
        self.send_actuation_points(Some(previous));
        match has_switched {
            true => vec![self.active_lighting_command()],
            false => Vec::new(),
        }
    }

    /// A refused edit changes nothing.
    pub fn edit(&mut self, edit: Edit) -> Result<Vec<DeviceCommand>, Refusal> {
        self.settings.check()?;
        let mut renamed = None;
        let active = &self.keypad_profile.name;
        let sets_light = match &edit {
            Edit::Profile {
                device,
                change: ProfileChange::Delete { name },
            } if name == self.active_profile(*device) => {
                return Err(Refusal::ActiveProfile { name: name.clone() });
            }
            Edit::Profile {
                device,
                change: ProfileChange::Rename { name, new_name },
            } => {
                renamed = Some((*device, name.clone(), new_name.clone()));
                false
            }
            Edit::SetEffect { profile, .. } | Edit::SetBrightness { profile, .. } => {
                profile == active
            }
            Edit::ImportProfile { name, .. } => name == active,
            _ => false,
        };

        let picked_light = match &edit {
            Edit::SetLiveEffect { target, .. } => Some(target.clone()),
            _ => None,
        };

        let previous = self.settings.edit(edit)?;
        let live = self.settings.live();
        match picked_light {
            Some(LiveLightTarget::Dock) if live.dock == previous.dock => {
                self.dock_light_picks += 1;
            }
            Some(LiveLightTarget::Naga { profile })
                if profile == self.naga_profile.name
                    && live.naga.profiles[&profile] == previous.naga.profiles[&profile] =>
            {
                self.naga_light_picks += 1;
            }
            _ => {}
        }
        let previous = &previous.tartarus.profiles[&self.keypad_profile.name];
        if let Some((device, name, new_name)) = renamed {
            self.active_profile_mut(device).rename(&name, &new_name);
        }
        let device_commands = self.follow_selections(previous);
        if !sets_light || !device_commands.is_empty() {
            return Ok(device_commands);
        }

        let lighting = self.profile().lighting.clone();
        let command = match previous.lighting == lighting {
            // Choosing the same light again is how a user repairs a keypad that shows another.
            true => DeviceCommand::ApplyLighting(lighting),
            false => DeviceCommand::UpdateLighting(lighting),
        };
        Ok(vec![command])
    }

    pub fn select_profile(
        &mut self,
        device: RemappedDevice,
        name: &ProfileName,
    ) -> Result<Vec<DeviceCommand>, Refusal> {
        self.settings.check()?;
        if !self.settings.live().has_profile(device, name) {
            return Err(Refusal::NoSuchProfile { name: name.clone() });
        }
        Ok(self.choose_profile(device, name))
    }

    /// Back to the last saved config.
    pub fn discard(&mut self) -> Result<Vec<DeviceCommand>, Refusal> {
        let previous = self.settings.discard()?;
        self.waiting.clear();
        self.is_light_waiting = false;
        let previous = &previous.tartarus.profiles[&self.keypad_profile.name];
        self.follow_selections(previous);
        // The keypad may still show a discarded colour.
        Ok(vec![self.active_lighting_command()])
    }

    pub fn state(&self) -> DaemonState {
        let has_pressure = self.analog_link.is_some();
        let is_attached = self.keypad.presence == KeypadPresence::Attached;
        let is_analog = self.settings.live().tartarus.input_mode == InputMode::Analog;
        let mut problems = self.problems.clone();
        if is_analog && is_attached && !has_pressure {
            problems.push(Problem::NoPressure);
        }
        let troubles = self.link_troubles.iter();
        problems.extend(troubles.map(|(link, trouble)| match (trouble, link) {
            (LinkTrouble::Unusable(reason), MouseLink::Dock) => Problem::DockUnusable {
                reason: reason.clone(),
            },
            (LinkTrouble::Unusable(reason), link) => Problem::MouseUnusable {
                link: *link,
                reason: reason.clone(),
            },
            (LinkTrouble::NoButtons(reason), _) => Problem::MouseButtonsUnusable {
                reason: reason.clone(),
            },
        }));
        let mut unsaved = self.settings.unsaved();
        if !self.waiting.is_empty() {
            unsaved.insert(UnsavedPart::MouseSettings);
        }
        if self.is_light_waiting {
            unsaved.insert(UnsavedPart::Naga);
        }

        DaemonState {
            settings: self.settings.state(),
            unsaved,
            active_profile: self.keypad_profile.name.clone(),
            focus: self.keypad_profile.selection.focus().clone(),
            keypad: KeypadState {
                has_pressure,
                ..self.keypad.clone()
            },
            naga: self.naga_state(),
            dock: self.dock.clone(),
            problems,
        }
    }

    /// Replaces an earlier problem of the same kind.
    pub fn report(&mut self, problem: Problem) {
        self.solve(|known| std::mem::discriminant(known) == std::mem::discriminant(&problem));
        self.problems.push(problem);
    }

    pub fn solve(&mut self, is_solved: impl Fn(&Problem) -> bool) {
        self.problems.retain(|problem| !is_solved(problem));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::{HoldKey, Stage, keypad_control};
    use crate::input_thread::input_channel;
    use crate::settings::InvalidSettings;
    use evdev::{EventType, KeyCode};
    use std::collections::BTreeMap;
    use tartarust_ipc::{
        BindAction, KeyActuation, Layer, LightingState, Macro, MacroName, MacroStep, Rgb,
        ScrollMode, SecondStep, Settings, ThumbAxisMode,
    };
    use tartarust_protocol::control::{NagaControl, ThumbDirection};

    impl Engine {
        fn key(&mut self, code: KeyCode, value: i32) -> Outcome {
            self.key_at(code, value, Instant::now())
        }

        fn key_at(&mut self, code: KeyCode, value: i32, now: Instant) -> Outcome {
            let control = keypad_control(code).expect("a key of the keypad");
            let event = ControlEvent {
                key: HoldKey::keypad(control),
                is_down: value == 1,
            };
            self.on_control(event, now)
        }
    }

    /// A deep press of the key adds Shift.
    fn deep_shift(key_name: &str) -> BTreeMap<GridKey, KeyActuation> {
        let ControlId::Grid(key) = control(key_name) else {
            panic!("only grid keys can be pressed deeper");
        };
        let second_step = SecondStep {
            actuation_point: 0xC0,
            key: KeyCode::KEY_LEFTSHIFT.into(),
        };
        let settings = KeyActuation {
            second_step: Some(second_step),
            ..KeyActuation::default()
        };
        BTreeMap::from([(key, settings)])
    }

    fn deep_press(code: KeyCode, is_down: bool) -> ControlEvent {
        let control = keypad_control(code).expect("a key of the keypad");
        let key = HoldKey {
            stage: Stage::Second,
            ..HoldKey::keypad(control)
        };
        ControlEvent { key, is_down }
    }

    /// The control that types the key of this name by itself.
    fn control(key_name: &str) -> ControlId {
        ControlId::all_of(RemappedDevice::Tartarus)
            .find(|control| control.factory_key() == Some(key_name))
            .expect("a key of the keypad")
    }

    fn config_with(default: &str, profiles: Vec<(&str, Profile)>) -> Config {
        let profiles = profiles
            .into_iter()
            .map(|(name, profile)| (name.into(), profile))
            .collect();
        let mut config = Config::default_single();
        config.tartarus.default_profile = default.into();
        config.tartarus.profiles = profiles;
        config
    }

    fn layered_config(
        base_binds: Vec<(&str, BindAction)>,
        hypershift_binds: Vec<(&str, BindAction)>,
    ) -> Config {
        let mut profile = Profile::default();
        for (key_name, action) in base_binds {
            profile.base.insert(control(key_name), action);
        }
        for (key_name, action) in hypershift_binds {
            profile.hypershift.insert(control(key_name), action);
        }
        config_with("default", vec![("default", profile)])
    }

    fn key_action(names: &[&str]) -> BindAction {
        BindAction::Key {
            keys: names.iter().map(|name| name.parse().unwrap()).collect(),
        }
    }

    fn emitted_keys(outcome: &Outcome) -> Vec<(u16, i32)> {
        frame_keys(&outcome.frames.concat())
    }

    fn frame_keys(frame: &Frame) -> Vec<(u16, i32)> {
        frame
            .iter()
            .filter(|event| event.event_type() == EventType::KEY)
            .map(|event| (event.code(), event.value()))
            .collect()
    }

    #[test]
    fn key_event_resolves_matching_name_bind() {
        let mut engine = Engine::new(layered_config(
            vec![("KEY_A", key_action(&["KEY_F1"]))],
            vec![],
        ));
        let down = engine.key(KeyCode::KEY_A, 1);
        assert_eq!(emitted_keys(&down), vec![(KeyCode::KEY_F1.0, 1)]);
    }

    #[test]
    fn passthrough_for_unbound_key() {
        let mut engine = Engine::new(layered_config(vec![], vec![]));
        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 1)),
            vec![(KeyCode::KEY_A.0, 1)]
        );
        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 0)),
            vec![(KeyCode::KEY_A.0, 0)]
        );
    }

    #[test]
    fn chord_presses_in_order_releases_in_reverse() {
        let mut engine = Engine::new(layered_config(
            vec![("KEY_A", key_action(&["KEY_LEFTCTRL", "KEY_C"]))],
            vec![],
        ));
        let down = engine.key(KeyCode::KEY_A, 1);
        assert_eq!(
            emitted_keys(&down),
            vec![(KeyCode::KEY_LEFTCTRL.0, 1), (KeyCode::KEY_C.0, 1)]
        );
        let release = engine.key(KeyCode::KEY_A, 0);
        assert_eq!(
            emitted_keys(&release),
            vec![(KeyCode::KEY_C.0, 0), (KeyCode::KEY_LEFTCTRL.0, 0)]
        );
    }

    #[test]
    fn disable_consumes_key() {
        let mut engine = Engine::new(layered_config(vec![("KEY_A", BindAction::Disable)], vec![]));
        assert!(emitted_keys(&engine.key(KeyCode::KEY_A, 1)).is_empty());
        assert!(emitted_keys(&engine.key(KeyCode::KEY_A, 0)).is_empty());
    }

    #[test]
    fn hypershift_bound_key_selects_secondary_layer() {
        let mut engine = Engine::new(layered_config(
            vec![
                ("KEY_LEFTALT", BindAction::Hypershift),
                ("KEY_A", key_action(&["KEY_1"])),
            ],
            vec![("KEY_A", key_action(&["KEY_F1"]))],
        ));
        assert!(emitted_keys(&engine.key(KeyCode::KEY_LEFTALT, 1)).is_empty());
        assert!(engine.keys.is_hypershift_held());
        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 1)),
            vec![(KeyCode::KEY_F1.0, 1)]
        );
        engine.key(KeyCode::KEY_LEFTALT, 0);
        assert!(!engine.keys.is_hypershift_held());
    }

    #[test]
    fn hypershift_released_mid_hold_releases_layer_action() {
        let mut engine = Engine::new(layered_config(
            vec![
                ("KEY_LEFTALT", BindAction::Hypershift),
                ("KEY_A", key_action(&["KEY_1"])),
            ],
            vec![("KEY_A", key_action(&["KEY_F1"]))],
        ));
        engine.key(KeyCode::KEY_LEFTALT, 1);
        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 1)),
            vec![(KeyCode::KEY_F1.0, 1)]
        );
        engine.key(KeyCode::KEY_LEFTALT, 0);
        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 0)),
            vec![(KeyCode::KEY_F1.0, 0)]
        );
    }

    #[test]
    fn hypershift_trigger_survives_profile_switch_mid_hold() {
        let mut first_profile = Profile::default();
        first_profile
            .base
            .insert(control("KEY_LEFTALT"), BindAction::Hypershift);
        first_profile.hypershift.insert(
            control("KEY_S"),
            BindAction::SwitchProfile { name: "p2".into() },
        );
        let second_profile = Profile::default();
        let mut engine = Engine::new(config_with(
            "p1",
            vec![("p1", first_profile), ("p2", second_profile)],
        ));

        engine.key(KeyCode::KEY_LEFTALT, 1);
        assert!(engine.keys.is_hypershift_held());
        engine.key(KeyCode::KEY_S, 1);
        assert_eq!(engine.active_profile(RemappedDevice::Tartarus), "p2");
        engine.key(KeyCode::KEY_S, 0);
        engine.key(KeyCode::KEY_LEFTALT, 0);
        assert!(
            !engine.keys.is_hypershift_held(),
            "trigger release must deactivate even after a mid-hold profile switch"
        );
    }

    #[test]
    fn shared_modifier_refcounted() {
        let mut engine = Engine::new(layered_config(
            vec![
                ("KEY_Q", key_action(&["KEY_LEFTCTRL", "KEY_A"])),
                ("KEY_W", key_action(&["KEY_LEFTCTRL", "KEY_B"])),
            ],
            vec![],
        ));
        engine.key(KeyCode::KEY_Q, 1);
        let second_press = engine.key(KeyCode::KEY_W, 1);
        assert_eq!(emitted_keys(&second_press), vec![(KeyCode::KEY_B.0, 1)]);
        let first_release = engine.key(KeyCode::KEY_Q, 0);
        assert_eq!(emitted_keys(&first_release), vec![(KeyCode::KEY_A.0, 0)]);
        let second_release = engine.key(KeyCode::KEY_W, 0);
        assert_eq!(
            emitted_keys(&second_release),
            vec![(KeyCode::KEY_B.0, 0), (KeyCode::KEY_LEFTCTRL.0, 0)]
        );
    }

    #[test]
    fn bound_switch_profile_emits_lighting_command() {
        let mut first_profile = Profile::default();
        first_profile.base.insert(
            control("KEY_A"),
            BindAction::SwitchProfile { name: "p2".into() },
        );
        let lighting = LightingState {
            effect: Effect::Static {
                color: Rgb::new(255, 0, 0),
            },
            brightness: 100,
        };
        let second_profile = Profile {
            lighting,
            ..Profile::default()
        };
        let mut engine = Engine::new(config_with(
            "p1",
            vec![("p1", first_profile), ("p2", second_profile)],
        ));
        let outcome = engine.key(KeyCode::KEY_A, 1);
        assert_eq!(engine.active_profile(RemappedDevice::Tartarus), "p2");
        assert!(outcome.commands.iter().any(|command| matches!(
            command,
            Command::DeviceCommand(DeviceCommand::ApplyLighting(lighting)) if lighting.brightness == 100
        )));
    }

    fn thumb_engine(mode: ThumbAxisMode, base_binds: Vec<(&str, BindAction)>) -> Engine {
        let mut profile = Profile {
            thumb_axis_mode: mode,
            ..Profile::default()
        };
        for (key_name, action) in base_binds {
            profile.base.insert(control(key_name), action);
        }
        Engine::new(config_with("default", vec![("default", profile)]))
    }

    fn press_up_and_left(engine: &mut Engine, start: Instant) -> Vec<(u16, i32)> {
        let mut keys = emitted_keys(&engine.key_at(KeyCode::KEY_UP, 1, start));
        let second = start + milliseconds(12);
        keys.extend(emitted_keys(&engine.key_at(KeyCode::KEY_LEFT, 1, second)));
        keys
    }

    #[test]
    fn a_diagonal_has_a_bind_of_its_own_in_eight_way_mode_only() {
        let binds = vec![
            ("KEY_HOME", key_action(&["KEY_F5"])),
            ("KEY_UP", key_action(&["KEY_W"])),
            ("KEY_LEFT", key_action(&["KEY_A"])),
        ];
        let start = Instant::now();

        let mut engine = thumb_engine(ThumbAxisMode::Eight, binds.clone());
        assert_eq!(
            press_up_and_left(&mut engine, start),
            vec![(KeyCode::KEY_F5.0, 1)]
        );
        let released_at = start + milliseconds(200);
        assert!(
            engine
                .key_at(KeyCode::KEY_UP, 0, released_at)
                .frames
                .is_empty()
        );
        let release = engine.key_at(KeyCode::KEY_LEFT, 0, released_at + milliseconds(5));
        assert_eq!(emitted_keys(&release), vec![(KeyCode::KEY_F5.0, 0)]);

        let mut engine = thumb_engine(ThumbAxisMode::Four, binds);
        assert_eq!(
            press_up_and_left(&mut engine, start),
            vec![(KeyCode::KEY_W.0, 1), (KeyCode::KEY_A.0, 1)]
        );
    }

    #[test]
    fn a_direction_next_to_a_bound_diagonal_acts_when_it_stays_alone() {
        let mut engine = thumb_engine(
            ThumbAxisMode::Eight,
            vec![
                ("KEY_HOME", key_action(&["KEY_F5"])),
                (
                    "KEY_UP",
                    BindAction::SwitchProfile {
                        name: "other".into(),
                    },
                ),
            ],
        );
        engine.edit(create("other")).unwrap();
        let start = Instant::now();
        engine.key_at(KeyCode::KEY_UP, 1, start);
        assert_eq!(engine.active_profile(RemappedDevice::Tartarus), "default");

        let deadline = engine.next_deadline().unwrap();
        assert_eq!(engine.run_due(deadline).commands.len(), 1);
        assert_eq!(engine.active_profile(RemappedDevice::Tartarus), "other");
        assert_eq!(engine.next_deadline(), None);
    }

    fn single_profile_engine() -> Engine {
        Engine::new(config_with(
            "default",
            vec![("default", Profile::default())],
        ))
    }

    fn auto_switch_engine(auto_switch: bool) -> Engine {
        let game_profile = Profile {
            linked_app: Some("game".into()),
            ..Profile::default()
        };
        let profiles = vec![("default", Profile::default()), ("fps", game_profile)];
        let mut config = config_with("default", profiles);
        config.auto_switch = auto_switch;
        Engine::new(config)
    }

    #[test]
    fn the_mouse_is_reached_through_the_best_link_that_works() {
        let mut engine = single_profile_engine();
        let report = |is_online, battery_percent| {
            LinkEvent::Mouse(Some(MouseReport {
                is_online,
                state: MouseState {
                    battery_percent,
                    ..MouseState::default()
                },
            }))
        };
        let naga = |engine: &Engine| {
            let naga = engine.state().naga;
            (
                naga.presence,
                naga.mouse.and_then(|mouse| mouse.battery_percent),
            )
        };
        let online = |link| NagaPresence::Online { link };
        assert_eq!(naga(&engine), (NagaPresence::Absent, None));
        engine.on_mouse_link(MouseLink::Dock, report(true, Some(80)));
        assert_eq!(naga(&engine), (online(MouseLink::Dock), Some(80)));
        engine.on_mouse_link(MouseLink::Cable, report(true, Some(81)));
        engine.on_mouse_link(MouseLink::Dock, report(false, Some(80)));
        assert_eq!(naga(&engine), (online(MouseLink::Cable), Some(81)));

        engine.on_mouse_link(MouseLink::Cable, LinkEvent::Detached);
        assert_eq!(naga(&engine), (NagaPresence::Asleep, Some(81)));
        engine.on_mouse_link(MouseLink::Dock, LinkEvent::Mouse(None));
        assert_eq!(naga(&engine).0, NagaPresence::Absent);
    }

    #[test]
    fn settings_for_the_mouse_wait_until_they_are_written() {
        let mut engine = single_profile_engine();
        let sleep = |seconds| StoredSetting::SleepAfter { seconds };
        let battery = StoredSetting::LowBattery { percent: 10 };
        let report = MouseReport {
            is_online: true,
            state: MouseState {
                stored: vec![sleep(300)],
                ..MouseState::default()
            },
        };
        engine.on_mouse_link(MouseLink::Dock, LinkEvent::Mouse(Some(report)));

        assert_eq!(
            engine.set_stored(sleep(1)),
            Err(Refusal::BadStoredSetting),
            "less than a minute"
        );
        assert_eq!(unsaved(&engine), []);
        engine.set_stored(sleep(600)).unwrap();
        engine.set_stored(sleep(900)).unwrap();
        assert_eq!(engine.settings_to_store(), [sleep(900)]);
        assert_eq!(unsaved(&engine), [UnsavedPart::MouseSettings]);
        engine.set_stored(sleep(300)).unwrap();
        assert_eq!(unsaved(&engine), [], "the mouse has this value already");

        engine.set_stored(sleep(600)).unwrap();
        engine.set_stored(battery.clone()).unwrap();
        engine.discard().unwrap();
        assert_eq!(unsaved(&engine), []);

        engine.set_stored(sleep(600)).unwrap();
        engine.set_stored(battery.clone()).unwrap();
        // The user has changed it once more while it was written.
        engine.set_stored(sleep(900)).unwrap();
        let results = vec![
            (sleep(600), Ok(())),
            (battery.clone(), Err(StoreFailure::Refused)),
        ];
        assert_eq!(engine.on_stored(results, None), Err(Refusal::SettingsWait));
        let waiting = |setting, failure| WaitingSetting { setting, failure };
        assert_eq!(
            engine.state().naga.waiting,
            [
                waiting(battery, Some(StoreFailure::Refused)),
                waiting(sleep(900), None)
            ]
        );
    }

    #[test]
    fn a_save_stores_the_light_of_the_default_profile() {
        let mut engine = single_profile_engine();
        let light = |effect, brightness| LiveLight { effect, brightness };
        let report = |engine: &mut Engine, stored_light| {
            let state = MouseState {
                stored_light,
                ..MouseState::default()
            };
            let is_online = true;
            let report = MouseReport { is_online, state };
            engine.on_mouse_link(MouseLink::Dock, LinkEvent::Mouse(Some(report)));
        };
        let save = |engine: &mut Engine, profile: &str, lighting: LiveLight| {
            let mut config = engine.settings.live().clone();
            let mut naga_profile = config.naga.profiles[&config.naga.default_profile].clone();
            naga_profile.lighting = lighting;
            config.naga.profiles.insert(profile.into(), naga_profile);
            engine.settings.mark_saved(config);
            engine.light_to_store()
        };

        let off = light(Some(Effect::None), Some(255));
        assert_eq!(
            save(&mut engine, "default", off.clone()),
            None,
            "no mouse yet"
        );
        report(&mut engine, light(Some(Effect::default()), Some(0)));
        assert_eq!(engine.light_to_store(), Some(off.clone()));
        assert_eq!(save(&mut engine, "default", LiveLight::default()), None);
        assert_eq!(save(&mut engine, "other", off.clone()), None);
        let create_other = Edit::Profile {
            device: RemappedDevice::Naga,
            change: ProfileChange::Create {
                name: "other".into(),
            },
        };
        engine.edit(create_other).unwrap();
        engine
            .select_profile(RemappedDevice::Naga, &"other".into())
            .unwrap();
        assert_eq!(engine.light_to_store(), None, "that of the active profile");
        let frame = Effect::Custom { frame: vec![] };
        let bright = light(None, Some(9));
        assert_eq!(
            save(&mut engine, "default", light(Some(frame), Some(9))),
            Some(bright)
        );

        save(&mut engine, "default", off.clone());
        report(&mut engine, light(Some(Effect::default()), Some(255)));
        assert_eq!(
            engine.light_to_store(),
            Some(light(Some(Effect::None), None))
        );
        report(&mut engine, off);
        assert_eq!(engine.light_to_store(), None);
    }

    #[test]
    fn a_light_that_the_mouse_has_not_stored_is_unsaved() {
        let mut engine = single_profile_engine();
        let asleep = || Some(Err(StoreFailure::NotOnline));
        assert_eq!(
            engine.on_stored(vec![], asleep()),
            Err(Refusal::SettingsWait)
        );
        assert_eq!(unsaved(&engine), [UnsavedPart::Naga]);
        engine.on_stored(vec![], Some(Ok(()))).unwrap();
        assert_eq!(unsaved(&engine), []);

        let _ = engine.on_stored(vec![], asleep());
        engine.discard().unwrap();
        assert_eq!(unsaved(&engine), []);
    }

    #[test]
    fn a_scroll_mode_that_waits_goes_when_a_key_sets_another_one() {
        let mut engine = single_profile_engine();
        let mode = |mode| StoredSetting::ScrollMode { mode };
        let [tactile, free_spin, precision] = [
            ScrollMode::Tactile,
            ScrollMode::FreeSpin,
            ScrollMode::PrecisionTactile,
        ]
        .map(mode);
        let report = |engine: &mut Engine, stored: &[&StoredSetting]| {
            let state = MouseState {
                stored: stored.iter().copied().cloned().collect(),
                ..MouseState::default()
            };
            let report = MouseReport {
                is_online: true,
                state,
            };
            engine.on_mouse_link(MouseLink::Dock, LinkEvent::Mouse(Some(report)));
        };
        engine.set_stored(free_spin.clone()).unwrap();
        report(&mut engine, &[]);
        report(&mut engine, &[&tactile]);
        report(&mut engine, &[&tactile]);
        assert_eq!(engine.settings_to_store(), std::slice::from_ref(&free_spin));
        report(&mut engine, &[&precision]);
        assert_eq!(engine.settings_to_store(), []);

        // The report after a save is no key, so it leaves a choice that was made in the meantime.
        engine.set_stored(free_spin.clone()).unwrap();
        engine.set_stored(tactile.clone()).unwrap();
        engine
            .on_stored(vec![(free_spin.clone(), Ok(()))], None)
            .unwrap();
        report(&mut engine, &[&free_spin]);
        assert_eq!(engine.settings_to_store(), [tactile]);
    }

    #[test]
    fn a_polling_rate_waits_for_a_connection_that_takes_it() {
        let mut engine = single_profile_engine();
        let rate = |hertz| StoredSetting::PollingRate { hertz };
        let online = |is_online| {
            let state = MouseState::default();
            LinkEvent::Mouse(Some(MouseReport { is_online, state }))
        };
        engine.on_mouse_link(MouseLink::Dongle, online(true));
        assert_eq!(
            engine.set_stored(rate(2000)),
            Err(Refusal::BadStoredSetting)
        );
        engine.set_stored(rate(500)).unwrap();
        engine.on_mouse_link(MouseLink::Dongle, LinkEvent::Detached);

        engine.on_mouse_link(MouseLink::Dock, LinkEvent::Dock(DockState::default()));
        engine.on_mouse_link(MouseLink::Dock, online(false));
        engine.set_stored(rate(4000)).unwrap();
        assert_eq!(engine.settings_to_store(), [rate(4000)]);

        engine.on_mouse_link(MouseLink::Cable, online(true));
        assert_eq!(engine.set_stored(rate(125)), Err(Refusal::BadStoredSetting));
        assert_eq!(engine.settings_to_store(), []);
        assert_eq!(unsaved(&engine), [UnsavedPart::MouseSettings]);
        engine.on_mouse_link(MouseLink::Cable, LinkEvent::Detached);
        assert_eq!(engine.settings_to_store(), [rate(4000)]);
    }

    /// A move from one link to another while a button is held.
    #[test]
    fn a_lost_mouse_link_releases_only_its_own_keys() {
        let mut engine = single_profile_engine();
        engine.key(KeyCode::KEY_Q, 1);
        let button = ControlEvent {
            key: HoldKey {
                link: LinkKind::Mouse(MouseLink::Dongle),
                control: "plate12-01".parse().unwrap(),
                stage: Stage::First,
            },
            is_down: true,
        };
        engine.on_control(button, Instant::now());
        let cable = engine.on_mouse_link(MouseLink::Cable, LinkEvent::Detached);
        assert!(cable.is_empty());
        let dongle = engine.on_mouse_link(MouseLink::Dongle, LinkEvent::Detached);
        let released: Vec<(u16, i32)> = dongle
            .iter()
            .map(|event| (event.code(), event.value()))
            .collect();
        assert_eq!(released, [(KeyCode::KEY_1.0, 0)]);
    }

    #[test]
    fn only_bound_buttons_are_taken_from_the_mouse() {
        let mut engine = single_profile_engine();
        let bind = |engine: &mut Engine, control: &str, layer, action| {
            let bind = Edit::SetBind {
                profile: "default".into(),
                layer,
                control: control.parse().unwrap(),
                action: Some(action),
            };
            engine.edit(bind).unwrap();
        };
        assert!(engine.wishes().naga.buttons.is_empty());
        bind(
            &mut engine,
            "dpi-up",
            Layer::Hypershift,
            key_action(&["KEY_A"]),
        );
        bind(&mut engine, "tilt-left", Layer::Base, BindAction::Disable);
        bind(
            &mut engine,
            "tilt-right",
            Layer::Base,
            BindAction::Passthrough,
        );
        bind(&mut engine, "plate6-01", Layer::Base, BindAction::Disable);
        let buttons = engine.wishes().naga.buttons;
        let controls: Vec<NagaControl> = buttons.iter().map(|button| button.control()).collect();
        assert_eq!(controls, [NagaControl::DpiUp, NagaControl::TiltLeft]);
    }

    #[test]
    fn a_key_of_the_keypad_can_change_the_mouse_once_per_press() {
        let action = DeviceAction::NextScrollMode;
        let bind = BindAction::Device(action);
        let mut engine = Engine::new(layered_config(vec![("KEY_A", bind)], vec![]));
        let down = engine.key(KeyCode::KEY_A, 1);
        assert_eq!(down.commands, [Command::ChangeWheel(WheelChange::Next)]);
        assert!(down.frames.is_empty(), "it types nothing");
        assert_eq!(engine.key(KeyCode::KEY_A, 0), Outcome::default());
    }

    fn online_with_stages(engine: &mut Engine, stages: &[u16]) {
        let state = MouseState {
            dpi: Some(stages[0]),
            stored: vec![StoredSetting::DpiStages {
                active: 1,
                stages: stages.to_vec(),
            }],
            ..MouseState::default()
        };
        let report = MouseReport {
            is_online: true,
            state,
        };
        engine.on_mouse_link(MouseLink::Dock, LinkEvent::Mouse(Some(report)));
    }

    #[test]
    fn a_key_picks_the_stage_beside_the_one_in_use() {
        let binds = vec![
            ("KEY_A", BindAction::Device(DeviceAction::DpiStageDown)),
            ("KEY_S", BindAction::Device(DeviceAction::DpiStageUp)),
            ("KEY_D", BindAction::Device(DeviceAction::NextDpiStage)),
        ];
        let mut engine = Engine::new(layered_config(binds, vec![]));
        let press = |engine: &mut Engine, code| {
            let outcome = engine.key(code, 1);
            assert!(outcome.has_new_state && outcome.commands.is_empty());
            engine.key(code, 0);
            let picked = engine.picked_stage;
            assert_eq!(engine.wishes().naga.dpi, picked.map(|picked| picked.dpi));
            picked.map(|picked| (picked.index, picked.dpi))
        };
        let [down, up, next] = [KeyCode::KEY_A, KeyCode::KEY_S, KeyCode::KEY_D];
        assert_eq!(press(&mut engine, up), None, "no mouse is there");
        online_with_stages(&mut engine, &[400, 800, 1600]);
        assert_eq!(press(&mut engine, down), Some((0, 400)), "the lowest");
        assert_eq!(press(&mut engine, up), Some((1, 800)));
        assert_eq!(press(&mut engine, up), Some((2, 1600)));
        assert_eq!(press(&mut engine, up), Some((2, 1600)), "the highest");
        assert_eq!(press(&mut engine, down), Some((1, 800)));
        assert_eq!(press(&mut engine, next), Some((2, 1600)));
        assert_eq!(press(&mut engine, next), Some((0, 400)));

        let mut engine = Engine::new(engine.settings.live().clone());
        online_with_stages(&mut engine, &[800, 1600, 1600]);
        let round = [(); 4].map(|()| press(&mut engine, next).unwrap().0);
        assert_eq!(round, [1, 2, 0, 1], "two stages may have the same DPI");
    }

    #[test]
    fn the_picked_stage_follows_its_dpi() {
        let mut engine = single_profile_engine();
        assert_eq!(engine.select_dpi_stage(1), Err(Refusal::MouseNotOnline));
        online_with_stages(&mut engine, &[800, 1600]);
        for stage in [0, 3] {
            assert_eq!(engine.select_dpi_stage(stage), Err(Refusal::NoSuchDpiStage));
        }
        engine.select_dpi_stage(2).unwrap();
        let mut save = |stages: &[u16]| {
            let setting = StoredSetting::DpiStages {
                active: 1,
                stages: stages.to_vec(),
            };
            engine.on_stored(vec![(setting, Ok(()))], None).unwrap();
            engine.picked_stage.map(|picked| (picked.index, picked.dpi))
        };
        assert_eq!(save(&[400, 800, 1600]), Some((2, 1600)));
        assert_eq!(save(&[400, 800]), None);

        // With a button of the mouse.
        for dpi in [3200, 800] {
            engine.on_mouse_link(MouseLink::Dock, LinkEvent::DpiPicked(dpi));
        }
        assert_eq!(engine.wishes().naga.dpi, Some(800));
        engine.on_mouse_link(MouseLink::Dock, LinkEvent::Detached);
        assert_eq!(engine.wishes().naga.dpi, Some(800), "for the next link");
    }

    /// A bind in the other layer makes the button send a key, so the driver has to do its work.
    #[test]
    fn three_buttons_keep_their_usual_work_beside_a_bind_for_hypershift() {
        let mut engine = single_profile_engine();
        let controls = ["scroll-mode", "dpi-up", "dpi-down", "tilt-left"];
        for control in controls {
            let bind = Edit::SetBind {
                profile: "default".into(),
                layer: Layer::Hypershift,
                control: control.parse().unwrap(),
                action: Some(key_action(&["KEY_B"])),
            };
            engine.edit(bind).unwrap();
        }
        online_with_stages(&mut engine, &[800, 1600]);
        let mut press = |control: &str| {
            let key = HoldKey {
                link: LinkKind::Mouse(MouseLink::Dock),
                control: control.parse().unwrap(),
                stage: Stage::First,
            };
            let down = engine.on_control(ControlEvent { key, is_down: true }, Instant::now());
            assert!(down.frames.is_empty(), "{control} types nothing");
            (down.commands, engine.wishes().naga.dpi)
        };
        let like_button = Command::ChangeWheel(WheelChange::LikeButton);
        assert_eq!(press("scroll-mode"), (vec![like_button], None));
        assert_eq!(press("dpi-up"), (vec![], Some(1600)));
        assert_eq!(press("dpi-down"), (vec![], Some(800)));
        assert_eq!(press("tilt-left"), (vec![], Some(800)));
    }

    #[test]
    fn a_second_step_belongs_to_the_press_of_the_first() {
        let deep_key = |action| Profile {
            base: BTreeMap::from([(control("KEY_A"), action)]),
            actuation: deep_shift("KEY_A"),
            ..Profile::default()
        };
        let disabled = config_with("one", vec![("one", deep_key(BindAction::Disable))]);
        let mut engine = Engine::new(disabled);
        engine.key(KeyCode::KEY_A, 1);
        let deep = engine.on_control(deep_press(KeyCode::KEY_A, true), Instant::now());
        assert!(deep.frames.is_empty(), "a disabled key stays silent");

        let switch = |name: &str| BindAction::SwitchProfile { name: name.into() };
        let plain = Profile {
            actuation: BTreeMap::new(),
            ..deep_key(switch("deep"))
        };
        let profiles = vec![("plain", plain), ("deep", deep_key(switch("plain")))];
        let mut engine = Engine::new(config_with("plain", profiles));
        for expected in [vec![], vec![(KeyCode::KEY_LEFTSHIFT.0, 1)]] {
            engine.key(KeyCode::KEY_A, 1);
            let deep = engine.on_control(deep_press(KeyCode::KEY_A, true), Instant::now());
            assert_eq!(emitted_keys(&deep), expected, "of the profile at the press");
            engine.on_control(deep_press(KeyCode::KEY_A, false), Instant::now());
            engine.key(KeyCode::KEY_A, 0);
        }
    }

    #[test]
    fn only_another_profile_sets_the_light() {
        let mut engine = auto_switch_engine(false);
        let focus = |engine: &mut Engine, class: &str| {
            let last_window = Some(class.into());
            engine.on_focus(FocusState::Watching { last_window }).len()
        };
        let auto_switch = |enabled| Edit::SetAutoSwitch { enabled };
        assert_eq!(focus(&mut engine, "game"), 0);
        assert_eq!(engine.edit(auto_switch(true)).unwrap().len(), 1);
        assert_eq!(engine.active_profile(RemappedDevice::Tartarus), "fps");
        assert_eq!(focus(&mut engine, "game"), 0);
        assert_eq!(
            engine
                .select_profile(RemappedDevice::Tartarus, &"fps".into())
                .unwrap()
                .len(),
            0
        );

        let rename = of_keypad(ProfileChange::Rename {
            name: "fps".into(),
            new_name: "shooter".into(),
        });
        assert_eq!(engine.edit(rename).unwrap().len(), 0);
        assert_eq!(engine.active_profile(RemappedDevice::Tartarus), "shooter");
        assert_eq!(focus(&mut engine, "terminal"), 1);
        assert_eq!(engine.active_profile(RemappedDevice::Tartarus), "default");
        assert_eq!(focus(&mut engine, "editor"), 0);
    }

    #[test]
    fn a_direction_held_when_the_keypad_was_lost_works_again() {
        let mut engine = single_profile_engine();
        engine.key(KeyCode::KEY_UP, 1);
        engine.detach();
        let press = engine.key(KeyCode::KEY_UP, 1);
        assert_eq!(emitted_keys(&press), vec![(KeyCode::KEY_UP.0, 1)]);
    }

    fn of_keypad(change: ProfileChange) -> Edit {
        Edit::Profile {
            device: RemappedDevice::Tartarus,
            change,
        }
    }

    fn create(name: &str) -> Edit {
        of_keypad(ProfileChange::Create { name: name.into() })
    }

    fn set_bind(key_name: &str, action: Option<BindAction>) -> Edit {
        Edit::SetBind {
            profile: "default".into(),
            layer: Layer::Base,
            control: control(key_name),
            action,
        }
    }

    fn set_brightness(profile: &str, brightness: u8) -> Edit {
        Edit::SetBrightness {
            profile: profile.into(),
            brightness,
        }
    }

    fn import(name: &str, profile: Profile) -> Edit {
        Edit::ImportProfile {
            name: name.into(),
            profile,
            macros: BTreeMap::new(),
            overwrite: true,
        }
    }

    #[test]
    fn switch_profile_mid_hold_releases_old_layer_action() {
        let mut first_profile = Profile::default();
        first_profile
            .base
            .insert(control("KEY_A"), key_action(&["KEY_1"]));
        let mut second_profile = Profile::default();
        second_profile
            .base
            .insert(control("KEY_A"), key_action(&["KEY_2"]));
        let mut engine = Engine::new(config_with(
            "p1",
            vec![("p1", first_profile), ("p2", second_profile)],
        ));

        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 1)),
            vec![(KeyCode::KEY_1.0, 1)]
        );
        engine
            .select_profile(RemappedDevice::Tartarus, &"p2".into())
            .unwrap();
        assert_eq!(engine.active_profile(RemappedDevice::Tartarus), "p2");
        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 0)),
            vec![(KeyCode::KEY_1.0, 0)]
        );
    }

    #[test]
    fn easing_a_deep_press_does_not_lift_a_held_shift() {
        let mut config = layered_config(vec![], vec![]);
        let profile = config.tartarus.profiles.get_mut("default").unwrap();
        profile.actuation = deep_shift("KEY_TAB");
        let mut engine = Engine::new(config);

        let shift = engine.key(KeyCode::KEY_LEFTSHIFT, 1);
        assert_eq!(emitted_keys(&shift), vec![(KeyCode::KEY_LEFTSHIFT.0, 1)]);
        engine.key(KeyCode::KEY_TAB, 1);
        for is_down in [true, false] {
            let event = deep_press(KeyCode::KEY_TAB, is_down);
            let outcome = engine.on_control(event, Instant::now());
            assert!(outcome.frames.is_empty(), "Shift stays down");
        }
        let released = engine.key(KeyCode::KEY_LEFTSHIFT, 0);
        assert_eq!(emitted_keys(&released), vec![(KeyCode::KEY_LEFTSHIFT.0, 0)]);

        for (is_down, value) in [(true, 1), (false, 0)] {
            let event = deep_press(KeyCode::KEY_TAB, is_down);
            let alone = engine.on_control(event, Instant::now());
            assert_eq!(
                emitted_keys(&alone),
                vec![(KeyCode::KEY_LEFTSHIFT.0, value)]
            );
        }
    }

    #[test]
    fn losing_the_keypad_releases_a_shared_output_once() {
        let mut engine = Engine::new(layered_config(
            vec![
                ("KEY_Q", key_action(&["KEY_LEFTCTRL", "KEY_A"])),
                ("KEY_W", key_action(&["KEY_LEFTCTRL", "KEY_B"])),
            ],
            vec![],
        ));
        engine.key(KeyCode::KEY_Q, 1);
        engine.key(KeyCode::KEY_W, 1);
        let mut released = frame_keys(&engine.detach());
        released.sort();
        let mut expected =
            [KeyCode::KEY_LEFTCTRL, KeyCode::KEY_A, KeyCode::KEY_B].map(|code| (code.0, 0));
        expected.sort();
        assert_eq!(released, expected);
        assert!(engine.detach().is_empty());
    }

    #[test]
    fn only_the_light_of_the_active_profile_is_sent() {
        let mut engine = single_profile_engine();
        engine.edit(create("other")).unwrap();
        let effect = Edit::SetEffect {
            profile: "default".into(),
            effect: Effect::None,
        };
        let lighting = LightingState {
            effect: Effect::None,
            ..LightingState::default()
        };

        assert_eq!(
            engine.edit(effect.clone()).unwrap(),
            [DeviceCommand::UpdateLighting(lighting.clone())]
        );
        assert_eq!(
            engine.edit(effect).unwrap(),
            [DeviceCommand::ApplyLighting(lighting.clone())],
            "choosing the same light again writes all of it"
        );
        assert_eq!(
            engine.edit(set_brightness("default", 42)).unwrap(),
            [DeviceCommand::UpdateLighting(LightingState {
                brightness: 42,
                ..lighting
            })]
        );
        assert!(engine.edit(set_brightness("other", 7)).unwrap().is_empty());
        assert!(engine.edit(create("third")).unwrap().is_empty());
    }

    #[test]
    fn an_import_over_the_active_profile_works_at_once() {
        let mut engine = Engine::new(layered_config(vec![("KEY_A", BindAction::Disable)], vec![]));
        let mut incoming = Profile::default();
        incoming
            .base
            .insert(control("KEY_A"), key_action(&["KEY_F5"]));
        incoming.lighting.brightness = 9;

        let commands = engine.edit(import("default", incoming.clone())).unwrap();
        assert_eq!(commands, [DeviceCommand::UpdateLighting(incoming.lighting)]);
        let down = engine.key(KeyCode::KEY_A, 1);
        assert_eq!(emitted_keys(&down), vec![(KeyCode::KEY_F5.0, 1)]);
    }

    #[test]
    fn the_active_profile_keeps_its_place() {
        let mut engine = single_profile_engine();
        engine.edit(create("other")).unwrap();
        engine
            .select_profile(RemappedDevice::Tartarus, &"other".into())
            .unwrap();
        assert_eq!(
            engine.edit(of_keypad(ProfileChange::Delete {
                name: "other".into()
            })),
            Err(Refusal::ActiveProfile {
                name: "other".into()
            })
        );
        let rename = of_keypad(ProfileChange::Rename {
            name: "other".into(),
            new_name: "new".into(),
        });
        engine.edit(rename).unwrap();
        assert_eq!(engine.active_profile(RemappedDevice::Tartarus), "new");
        assert!(
            engine
                .select_profile(RemappedDevice::Tartarus, &"other".into())
                .is_err()
        );
    }

    /// Calibration belongs to the profile, so a switch changes it, too.
    #[test]
    fn only_changed_actuation_points_are_sent() {
        let deep = |actuation_point| KeyActuation {
            actuation_point,
            ..KeyActuation::default()
        };
        let key = GridKey::at(5).unwrap();
        let mut config = config_with("default", vec![("default", Profile::default())]);
        config.tartarus.input_mode = InputMode::Analog;
        let mut engine = Engine::new(config);
        let (input, input_receiver) = input_channel().unwrap();
        engine.attach(None, None, Some(AnalogLink { input }));
        assert!(engine.state().keypad.has_pressure);
        assert_eq!(input_receiver.messages.try_iter().count(), 20);

        let expect_update = |settings: KeyActuation| {
            let sent: Vec<InputMessage> = input_receiver.messages.try_iter().collect();
            let [InputMessage::Actuation(update)] = &sent[..] else {
                panic!("expected one update, got {}", sent.len());
            };
            assert_eq!((update.key, update.settings), (key, settings));
        };
        let set = |profile: &str, actuation_point| Edit::SetActuation {
            profile: profile.into(),
            keys: BTreeMap::from([(key, deep(actuation_point))]),
        };
        engine.edit(set("default", 0x90)).unwrap();
        expect_update(deep(0x90));
        engine.discard().unwrap();
        expect_update(KeyActuation::default());

        engine.edit(create("other")).unwrap();
        engine.edit(set("other", 0xA0)).unwrap();
        assert_eq!(input_receiver.messages.try_iter().count(), 0);
        engine
            .select_profile(RemappedDevice::Tartarus, &"other".into())
            .unwrap();
        expect_update(deep(0xA0));
        engine.discard().unwrap();
        expect_update(KeyActuation::default());
    }

    #[test]
    fn discard_restores_the_saved_config_its_profile_and_its_light() {
        let mut engine = single_profile_engine();
        let before = engine.state();
        let saved_light = engine.active_lighting_command();

        engine.edit(set_brightness("default", 7)).unwrap();
        assert_eq!(
            engine.discard().unwrap(),
            std::slice::from_ref(&saved_light)
        );
        engine.edit(create("scratch")).unwrap();
        engine
            .select_profile(RemappedDevice::Tartarus, &"scratch".into())
            .unwrap();
        assert_eq!(unsaved(&engine), [UnsavedPart::Keypad]);
        assert_eq!(engine.discard().unwrap(), [saved_light]);
        assert_eq!(engine.state(), before);
    }

    fn unsaved(engine: &Engine) -> Vec<UnsavedPart> {
        engine.state().unsaved.into_iter().collect()
    }

    #[test]
    fn unsaved_means_different_from_what_is_on_disk() {
        let mut engine = single_profile_engine();
        assert_eq!(unsaved(&engine), []);
        engine
            .edit(set_bind("KEY_A", Some(BindAction::Disable)))
            .unwrap();
        assert_eq!(unsaved(&engine), [UnsavedPart::Keypad]);
        engine.edit(set_bind("KEY_A", None)).unwrap();
        assert_eq!(unsaved(&engine), [], "undone by hand");

        engine
            .edit(set_bind("KEY_A", Some(BindAction::Disable)))
            .unwrap();
        let written = engine.settings.to_save().unwrap();
        engine.edit(set_bind("KEY_A", None)).unwrap();
        engine.settings.mark_saved(written);
        assert_eq!(
            unsaved(&engine),
            [UnsavedPart::Keypad],
            "edited while the save ran"
        );
    }

    #[test]
    fn a_light_that_is_picked_again_is_wished_for_again() {
        let mut engine = single_profile_engine();
        let naga = LiveLightTarget::Naga {
            profile: "default".into(),
        };
        let pick = |engine: &mut Engine, target: &LiveLightTarget| {
            let edit = Edit::SetLiveEffect {
                target: target.clone(),
                effect: Some(Effect::default()),
            };
            engine.edit(edit).unwrap();
            let wishes = engine.wishes();
            (wishes.dock.picks, wishes.naga.light.picks)
        };
        assert_eq!(pick(&mut engine, &LiveLightTarget::Dock), (0, 0));
        assert_eq!(pick(&mut engine, &LiveLightTarget::Dock), (1, 0));
        assert_eq!(pick(&mut engine, &naga), (1, 0));
        assert_eq!(pick(&mut engine, &naga), (1, 1));
    }

    #[test]
    fn what_an_earlier_daemon_had_not_saved_is_still_unsaved() {
        let saved = Config::default_single();
        let mut live = saved.clone();
        live.auto_switch = !saved.auto_switch;
        let sleep = StoredSetting::SleepAfter { seconds: 600 };
        let edits = UnsavedEdits {
            live: live.clone(),
            waiting: vec![sleep.clone()],
        };
        let mut engine = Engine::with_edits(edits, saved.clone());
        let parts = [UnsavedPart::MouseSettings, UnsavedPart::General];
        assert_eq!(unsaved(&engine), parts);
        assert_eq!(*engine.settings.live(), live);
        assert_eq!(engine.settings_to_store(), [sleep]);
        engine.discard().unwrap();
        assert_eq!(*engine.settings.live(), saved);
        assert_eq!(unsaved(&engine), []);
    }

    #[test]
    fn each_edit_leaves_its_own_part_unsaved() {
        let edits = [
            (create("other"), UnsavedPart::Keypad),
            (
                Edit::Profile {
                    device: RemappedDevice::Naga,
                    change: ProfileChange::Create {
                        name: "other".into(),
                    },
                },
                UnsavedPart::Naga,
            ),
            (
                Edit::SetLiveBrightness {
                    target: LiveLightTarget::Dock,
                    brightness: Some(9),
                },
                UnsavedPart::Dock,
            ),
            (
                Edit::SetMacro {
                    name: "hi".into(),
                    steps: Vec::new(),
                },
                UnsavedPart::Macros,
            ),
            (Edit::SetAutoSwitch { enabled: false }, UnsavedPart::General),
        ];
        for (edit, part) in edits {
            let mut engine = single_profile_engine();
            engine.edit(edit).unwrap();
            assert_eq!(unsaved(&engine), [part]);
        }
    }

    #[test]
    fn a_broken_config_file_is_left_alone() {
        let mut engine = single_profile_engine();
        engine.settings.invalid = Some(InvalidSettings {
            line: Some(3),
            reason: "expected `=`".into(),
        });
        assert_eq!(engine.edit(create("new")), Err(Refusal::SettingsInvalid));
        assert_eq!(engine.discard(), Err(Refusal::SettingsInvalid));
        assert!(matches!(
            engine.state().settings,
            Settings::Invalid { line: Some(3), .. }
        ));
    }

    #[test]
    fn the_state_follows_the_keypad() {
        let mut engine = single_profile_engine();
        engine.report(Problem::KeypadUnusable {
            reason: "no access".into(),
        });
        engine.report(Problem::KeypadUnusable {
            reason: "in use".into(),
        });
        assert_eq!(engine.state().problems.len(), 1);
        engine.on_key_held();
        assert_eq!(engine.state().keypad.presence, KeypadPresence::KeyHeld);

        engine.attach(Some("v1.02".into()), None, None);
        let state = engine.state();
        assert_eq!(state.keypad.presence, KeypadPresence::Attached);
        assert_eq!(state.keypad.firmware.as_deref(), Some("v1.02"));
        assert!(state.problems.is_empty());

        engine.key(KeyCode::KEY_X, 1);
        assert_eq!(frame_keys(&engine.detach()), vec![(KeyCode::KEY_X.0, 0)]);
        assert_eq!(engine.state().keypad, KeypadState::default());
    }

    #[test]
    fn missing_pressure_is_a_problem_in_analog_mode_only() {
        for input_mode in [InputMode::Digital, InputMode::Analog] {
            let mut config = config_with("default", vec![("default", Profile::default())]);
            config.tartarus.input_mode = input_mode;
            let mut engine = Engine::new(config);
            let (input, _input_receiver) = input_channel().unwrap();
            engine.attach(None, None, Some(AnalogLink { input }));
            assert!(engine.state().problems.is_empty());

            engine.on_pressure_lost();
            let expected = match input_mode {
                InputMode::Digital => vec![],
                InputMode::Analog => vec![Problem::NoPressure],
            };
            assert_eq!(engine.state().problems, expected);
        }
    }

    fn milliseconds(count: u64) -> std::time::Duration {
        std::time::Duration::from_millis(count)
    }

    /// KEY_1 plays Ctrl+C with a delay before each step but the first. KEY_2 plays Ctrl+V
    /// the same way. KEY_3 presses Shift and forgets to release it. KEY_4 types a click.
    /// KEY_5 is Ctrl, and a deep press of KEY_A adds Shift.
    fn macro_engine() -> Engine {
        let press = |name: &str| MacroStep::Press {
            key: name.parse().unwrap(),
        };
        let release = |name: &str| MacroStep::Release {
            key: name.parse().unwrap(),
        };
        let delay = MacroStep::Delay { milliseconds: 100 };
        let chord = |key_name: &str| {
            vec![
                press("KEY_LEFTCTRL"),
                delay.clone(),
                press(key_name),
                delay.clone(),
                release(key_name),
                delay.clone(),
                release("KEY_LEFTCTRL"),
            ]
        };
        let macros = [
            ("KEY_1", "copy", chord("KEY_C")),
            ("KEY_2", "paste", chord("KEY_V")),
            (
                "KEY_3",
                "stuck",
                vec![press("KEY_LEFTSHIFT"), delay.clone()],
            ),
            (
                "KEY_4",
                "click",
                vec![press("BTN_LEFT"), release("BTN_LEFT")],
            ),
        ];

        let mut config = layered_config(vec![], vec![]);
        config
            .tartarus
            .profiles
            .insert("other".into(), Profile::default());
        for (key_name, macro_name, steps) in macros {
            let name = MacroName::from(macro_name);
            let action = BindAction::Macro { name: name.clone() };
            config
                .tartarus
                .profiles
                .get_mut("default")
                .unwrap()
                .base
                .insert(control(key_name), action);
            config.macros.insert(name, Macro { steps });
        }
        let profile = config.tartarus.profiles.get_mut("default").unwrap();
        profile
            .base
            .insert(control("KEY_5"), key_action(&["KEY_LEFTCTRL"]));
        profile.actuation = deep_shift("KEY_A");
        Engine::new(config)
    }

    fn due_keys(engine: &mut Engine, now: Instant) -> Vec<(u16, i32)> {
        emitted_keys(&engine.run_due(now))
    }

    #[test]
    fn other_keys_work_while_a_macro_waits() {
        let mut engine = macro_engine();
        let start = Instant::now();
        let started = engine.key_at(KeyCode::KEY_1, 1, start);
        assert_eq!(emitted_keys(&started), vec![(KeyCode::KEY_LEFTCTRL.0, 1)]);
        assert_eq!(engine.next_deadline(), Some(start + milliseconds(100)));

        let press = engine.key_at(KeyCode::KEY_W, 1, start + milliseconds(20));
        assert_eq!(emitted_keys(&press), vec![(KeyCode::KEY_W.0, 1)]);
        assert!(due_keys(&mut engine, start + milliseconds(99)).is_empty());
        assert_eq!(
            due_keys(&mut engine, start + milliseconds(100)),
            vec![(KeyCode::KEY_C.0, 1)]
        );

        let release = engine.key_at(KeyCode::KEY_W, 0, start + milliseconds(150));
        assert_eq!(emitted_keys(&release), vec![(KeyCode::KEY_W.0, 0)]);
        assert_eq!(
            due_keys(&mut engine, start + milliseconds(300)),
            vec![(KeyCode::KEY_C.0, 0), (KeyCode::KEY_LEFTCTRL.0, 0)]
        );
        assert_eq!(engine.next_deadline(), None);
    }

    #[test]
    fn pressing_the_key_again_stops_its_macro_even_in_another_profile() {
        let mut engine = macro_engine();
        let start = Instant::now();
        engine.key_at(KeyCode::KEY_1, 1, start);
        engine.key_at(KeyCode::KEY_1, 0, start);
        engine.run_due(start + milliseconds(100));
        engine
            .select_profile(RemappedDevice::Tartarus, &"other".into())
            .unwrap();

        let stopped = engine.key_at(KeyCode::KEY_1, 1, start + milliseconds(150));
        assert_eq!(
            emitted_keys(&stopped),
            vec![(KeyCode::KEY_C.0, 0), (KeyCode::KEY_LEFTCTRL.0, 0)]
        );
        assert_eq!(engine.next_deadline(), None);

        let released = engine.key_at(KeyCode::KEY_1, 0, start + milliseconds(160));
        assert!(released.frames.is_empty());
        let pressed = engine.key_at(KeyCode::KEY_1, 1, start + milliseconds(170));
        assert_eq!(
            emitted_keys(&pressed),
            vec![(KeyCode::KEY_1.0, 1)],
            "the other profile's bind applies once the macro is gone"
        );
    }

    #[test]
    fn two_macros_and_a_finger_share_a_key() {
        let mut engine = macro_engine();
        let start = Instant::now();
        engine.key_at(KeyCode::KEY_1, 1, start);
        let second = engine.key_at(KeyCode::KEY_2, 1, start + milliseconds(50));
        assert!(second.frames.is_empty(), "Ctrl is already down");
        let finger = engine.key_at(KeyCode::KEY_5, 1, start + milliseconds(60));
        assert!(finger.frames.is_empty());

        let first_macro_over = due_keys(&mut engine, start + milliseconds(300));
        assert!(!first_macro_over.contains(&(KeyCode::KEY_LEFTCTRL.0, 0)));
        let second_macro_over = due_keys(&mut engine, start + milliseconds(350));
        assert!(second_macro_over.is_empty(), "the finger still holds Ctrl");
        let released = engine.key_at(KeyCode::KEY_5, 0, start + milliseconds(400));
        assert_eq!(emitted_keys(&released), vec![(KeyCode::KEY_LEFTCTRL.0, 0)]);
    }

    #[test]
    fn a_macro_that_forgets_a_release_leaves_nothing_down() {
        let mut engine = macro_engine();
        let start = Instant::now();
        engine.key_at(KeyCode::KEY_3, 1, start);
        assert_eq!(
            due_keys(&mut engine, start + milliseconds(100)),
            vec![(KeyCode::KEY_LEFTSHIFT.0, 0)]
        );
    }

    #[test]
    fn a_click_without_a_delay_is_two_frames() {
        let mut engine = macro_engine();
        let click = engine.key(KeyCode::KEY_4, 1);
        let frames: Vec<_> = click.frames.iter().map(frame_keys).collect();
        assert_eq!(
            frames,
            vec![
                vec![(KeyCode::BTN_LEFT.0, 1)],
                vec![(KeyCode::BTN_LEFT.0, 0)]
            ]
        );
    }

    #[test]
    fn losing_the_keypad_stops_its_macros() {
        let mut engine = macro_engine();
        engine.key(KeyCode::KEY_1, 1);
        assert_eq!(
            frame_keys(&engine.detach()),
            vec![(KeyCode::KEY_LEFTCTRL.0, 0)]
        );
        assert_eq!(engine.next_deadline(), None);
    }

    /// Follows the virtual keyboard: a key may only go down when it is up and the reverse.
    #[derive(Default)]
    struct VirtualKeyboard {
        down: std::collections::HashSet<u16>,
    }

    impl VirtualKeyboard {
        fn write(&mut self, frames: &[Frame], history: &str) {
            for (code, value) in frame_keys(&frames.concat()) {
                let changed = match value {
                    1 => self.down.insert(code),
                    _ => self.down.remove(&code),
                };
                assert!(changed, "key {code} was already {value} after {history}");
            }
        }
    }

    #[test]
    fn random_sequences_leave_no_key_down() {
        let keys = [
            KeyCode::KEY_1,
            KeyCode::KEY_2,
            KeyCode::KEY_3,
            KeyCode::KEY_4,
            KeyCode::KEY_A,
            KeyCode::KEY_C,
            KeyCode::KEY_5,
            KeyCode::KEY_LEFTALT,
            KeyCode::KEY_UP,
            KeyCode::KEY_LEFT,
            KeyCode::KEY_RIGHT,
        ];
        let diagonals = ThumbDirection::DIAGONALS.map(ControlId::Thumb);
        let binds = [
            None,
            Some(BindAction::Disable),
            Some(BindAction::Hypershift),
            Some(key_action(&["KEY_LEFTCTRL", "KEY_C"])),
            Some(BindAction::Macro {
                name: "stuck".into(),
            }),
            Some(BindAction::SwitchProfile {
                name: "other".into(),
            }),
        ];

        for seed in 1..=400u64 {
            let mut random = seed;
            // xorshift, so that a failure can be repeated from its seed.
            let mut pick = |count: usize| {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                (random % count as u64) as usize
            };
            let mut engine = macro_engine();
            let mut keyboard = VirtualKeyboard::default();
            let mut now = Instant::now();

            for step in 0..120 {
                let history = format!("seed {seed}, step {step}");
                now += milliseconds(pick(60) as u64);
                keyboard.write(&engine.run_due(now).frames, &history);
                let key = keys[pick(keys.len())];
                let profile = ProfileName::from(["default", "other"][pick(2)]);
                match pick(20) {
                    0 => {
                        engine
                            .select_profile(RemappedDevice::Tartarus, &profile)
                            .unwrap();
                    }
                    1 => {
                        let bind = Edit::SetBind {
                            profile,
                            layer: [Layer::Base, Layer::Hypershift][pick(2)],
                            control: [keypad_control(key).unwrap(), diagonals[pick(4)]][pick(2)],
                            action: binds[pick(binds.len())].clone(),
                        };
                        engine.edit(bind).unwrap();
                    }
                    2 => {
                        let mode = [ThumbAxisMode::Four, ThumbAxisMode::Eight][pick(2)];
                        engine
                            .edit(Edit::SetThumbAxisMode { profile, mode })
                            .unwrap();
                    }
                    4 | 5 => {
                        let event = deep_press(KeyCode::KEY_A, pick(2) == 1);
                        keyboard.write(&engine.on_control(event, now).frames, &history);
                    }
                    3 if pick(5) == 0 => {
                        keyboard.write(&[engine.detach()], &history);
                        assert!(keyboard.down.is_empty(), "{history}");
                    }
                    _ => {
                        let outcome = engine.key_at(key, pick(2) as i32, now);
                        keyboard.write(&outcome.frames, &history);
                    }
                }
            }

            for key in keys {
                keyboard.write(&engine.key_at(key, 0, now).frames, "the last releases");
            }
            let deep_release = deep_press(KeyCode::KEY_A, false);
            let released = engine.on_control(deep_release, now);
            keyboard.write(&released.frames, "the last releases");
            keyboard.write(
                &engine.run_due(now + milliseconds(10_000)).frames,
                "the last macros",
            );
            assert!(keyboard.down.is_empty(), "seed {seed}: {:?}", keyboard.down);
            assert!(!engine.keys.is_hypershift_held(), "seed {seed}");
        }
    }
}
