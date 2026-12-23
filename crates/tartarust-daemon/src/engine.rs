use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use evdev::{InputEvent, KeyCode, KeyEvent};

use tartarust_ipc::config::{AnalogConfig, Config, InputMode};
use tartarust_ipc::model::{BindAction, Layer, LightingState, Macro, MacroStep, ThumbAxisMode};
use tartarust_ipc::{DaemonState, Edit, KeypadPresence, KeypadState, Problem, Refusal, Settings};

use crate::analog_source::ActuationUpdate;
use crate::device::DeviceCommand;
use crate::input_thread::InputMessage;
use crate::key_delay::KeyDelayHistogram;
use crate::link::AnalogLink;
use crate::macros::{MacroEvent, Playback, Progress};
use crate::thumb_pad::{self, DirectionChange, ThumbPad};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    DeviceCommand(DeviceCommand),
    LaunchProgram(Vec<String>),
}

/// Events that the desktop sees as one. uinput appends the closing `SYN_REPORT`.
pub type Frame = Vec<InputEvent>;

#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// A bind is one frame, and so is every step of a macro. libinput compares mouse
    /// buttons only at the end of a frame, so a click within one would be lost.
    pub frames: Vec<Frame>,
    pub commands: Vec<Command>,
}

fn key_event(code: KeyCode, down: bool) -> InputEvent {
    *KeyEvent::new(code, i32::from(down))
}

type HeldOutput = Vec<KeyCode>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidSettings {
    pub line: Option<usize>,
    pub reason: String,
}

pub struct Engine {
    config: Config,
    /// Not `default_profile`, which is the profile at the start and is saved.
    active_profile: String,
    /// Unsaved state is a diff against this rather than a sticky flag, so
    /// manually reverting an edit reads as clean again.
    saved: Config,

    /// A set, not a bool, so that releasing one of two Hypershift keys leaves the
    /// layer active.
    hypershift_held_by: std::collections::HashSet<KeyCode>,
    /// A press resolves its action once and the release replays these outputs
    /// without re-resolving, so a profile or layer change mid-hold cannot strand a key.
    held: HashMap<KeyCode, HeldOutput>,
    /// An output held by several physical keys or macros is released only by the last one.
    output_refcount: HashMap<KeyCode, u32>,
    playbacks: Vec<Playback>,
    thumb_pad: ThumbPad,

    keypad: KeypadState,
    problems: Vec<Problem>,
    /// The config file is broken, and `config` is a stand-in.
    pub invalid_settings: Option<InvalidSettings>,
    pub key_delays: KeyDelayHistogram,

    analog_link: Option<AnalogLink>,
}

impl Engine {
    /// The map keys are the authoritative profile and macro names, since a
    /// hand-written config may omit or mistype the inline `name`. They are stamped
    /// before `saved` is cloned so that a fresh engine reads clean.
    pub fn new(mut config: Config) -> Self {
        for (profile_name, profile) in config.profiles.iter_mut() {
            profile.name = profile_name.clone();
        }
        for (macro_name, definition) in config.macros.iter_mut() {
            definition.name = macro_name.clone();
        }

        let saved = config.clone();
        Engine {
            active_profile: config.default_profile.clone(),
            config,
            saved,
            hypershift_held_by: std::collections::HashSet::new(),
            held: HashMap::new(),
            output_refcount: HashMap::new(),
            playbacks: Vec::new(),
            thumb_pad: ThumbPad::default(),
            keypad: KeypadState::default(),
            problems: Vec::new(),
            invalid_settings: None,
            key_delays: KeyDelayHistogram::default(),
            analog_link: None,
        }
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

    /// No key-up will arrive any more, so all keys go up.
    pub fn detach(&mut self) -> Frame {
        self.keypad = KeypadState::default();
        self.analog_link = None;
        self.release_all()
    }

    /// Sends those that differ from `previous`.
    fn send_actuation_points(&self, previous: Option<&AnalogConfig>) {
        let Some(link) = &self.analog_link else {
            return;
        };
        for (index_text, analog_key) in &self.config.analog.keys {
            if previous.is_some_and(|previous| previous.keys.get(index_text) == Some(analog_key)) {
                continue;
            }
            if let Ok(index) = index_text.parse::<usize>() {
                link.input.send(InputMessage::Actuation(ActuationUpdate {
                    index,
                    settings: analog_key.clone(),
                }));
            }
        }
    }

    pub fn active_profile(&self) -> &str {
        &self.active_profile
    }

    pub fn active_profile_thumb_axis_mode(&self) -> ThumbAxisMode {
        self.config
            .profiles
            .get(&self.active_profile)
            .map(|profile| profile.thumb_axis_mode)
            .unwrap_or_default()
    }

    pub fn hypershift_active(&self) -> bool {
        !self.hypershift_held_by.is_empty()
    }

    pub fn config_snapshot(&self) -> Config {
        self.config.clone()
    }

    /// Takes what was written, because edits can arrive while a save runs.
    pub fn mark_saved(&mut self, written: Config) {
        self.saved = written;
    }

    fn active_lighting(&self) -> LightingState {
        self.config
            .profiles
            .get(&self.active_profile)
            .map(|profile| profile.lighting.clone())
            .unwrap_or_default()
    }

    pub fn active_lighting_command(&self) -> DeviceCommand {
        DeviceCommand::ApplyLighting(self.active_lighting())
    }

    /// `now` is an argument so that tests can play macros without waiting.
    pub fn handle_key(&mut self, code: KeyCode, value: i32, now: Instant) -> Outcome {
        let is_down = match value {
            1 => true,
            0 => false,
            // Autorepeat must not re-press a chord or re-fire a macro.
            _ => return Outcome::default(),
        };

        let mut outcome = Outcome::default();
        if thumb_pad::is_switch(code) {
            let diagonals = self.bound_diagonals();
            let changes = self.thumb_pad.on_switch(code, is_down, now, &diagonals);
            self.follow_thumb_pad(changes, now, &mut outcome);
        } else if is_down {
            self.on_press(code, now, &mut outcome);
        } else {
            self.on_release(code, &mut outcome);
        }
        outcome
    }

    /// When a macro step or a decision about the thumb pad is due. [`Engine::run_due`] has to be
    /// called then.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.playbacks
            .iter()
            .map(|playback| playback.due)
            .chain(self.thumb_pad.next_deadline())
            .min()
    }

    pub fn run_due(&mut self, now: Instant) -> Outcome {
        let mut outcome = Outcome::default();
        for playback in std::mem::take(&mut self.playbacks) {
            self.play(playback, now, &mut outcome.frames);
        }

        let diagonals = self.bound_diagonals();
        let changes = self.thumb_pad.run_due(now, &diagonals);
        self.follow_thumb_pad(changes, now, &mut outcome);
        outcome
    }

    fn bound_diagonals(&self) -> Vec<KeyCode> {
        if self.active_profile_thumb_axis_mode() == ThumbAxisMode::Four {
            return Vec::new();
        }
        thumb_pad::DIAGONALS
            .iter()
            .map(|(diagonal, _)| *diagonal)
            .filter(|diagonal| {
                !matches!(
                    self.resolve(*diagonal),
                    None | Some(BindAction::Passthrough)
                )
            })
            .collect()
    }

    fn follow_thumb_pad(
        &mut self,
        changes: Vec<DirectionChange>,
        now: Instant,
        outcome: &mut Outcome,
    ) {
        for change in changes {
            match change {
                DirectionChange::Press(direction) => self.on_press(direction, now, outcome),
                DirectionChange::Release(direction) => self.on_release(direction, outcome),
            }
        }
    }

    /// Plays the due steps and keeps the macro if it is not over.
    fn play(&mut self, mut playback: Playback, now: Instant, frames: &mut Vec<Frame>) {
        loop {
            let mut frame = Frame::new();
            match playback.advance(now) {
                Progress::Event(MacroEvent::Press(code)) => self.press_output(code, &mut frame),
                Progress::Event(MacroEvent::Release(code)) => self.release_output(code, &mut frame),
                Progress::Waiting => return self.playbacks.push(playback),
                Progress::Over => return self.end(playback, frames),
            }
            push_frame(frames, frame);
        }
    }

    fn end(&mut self, playback: Playback, frames: &mut Vec<Frame>) {
        let mut frame = Frame::new();
        for code in playback.into_held_keys() {
            self.release_output(code, &mut frame);
        }
        push_frame(frames, frame);
    }

    fn on_press(&mut self, code: KeyCode, now: Instant, outcome: &mut Outcome) {
        if self.held.contains_key(&code) {
            return;
        }

        // Before any bind is looked up, so that it also works after a profile switch.
        let (stopped, playing): (Vec<_>, Vec<_>) = std::mem::take(&mut self.playbacks)
            .into_iter()
            .partition(|playback| playback.started_by == code);
        self.playbacks = playing;
        if !stopped.is_empty() {
            for playback in stopped {
                self.end(playback, &mut outcome.frames);
            }
            self.held.insert(code, HeldOutput::new());
            return;
        }

        let mut frame = Frame::new();
        let mut pressed = HeldOutput::new();
        match self.resolve(code) {
            Some(BindAction::Hypershift) => {
                self.hypershift_held_by.insert(code);
            }
            Some(BindAction::Key { keys }) => {
                for name in &keys {
                    if let Some(output_code) = parse_key(name) {
                        self.press_output(output_code, &mut frame);
                        pressed.push(output_code);
                    } else {
                        tracing::warn!(%name, "bind references unknown key name; skipping");
                    }
                }
            }
            Some(BindAction::MouseButton { button }) => {
                if let Some(button_code) = parse_key(&button) {
                    self.press_output(button_code, &mut frame);
                    pressed.push(button_code);
                } else {
                    tracing::warn!(%button, "bind references unknown button; skipping");
                }
            }
            Some(BindAction::Macro { name }) => match self.config.macros.get(&name) {
                Some(definition) => {
                    let playback = Playback::new(&definition.steps, code, now);
                    self.play(playback, now, &mut outcome.frames);
                }
                None => tracing::warn!(%name, "bind references undefined macro"),
            },
            Some(BindAction::SwitchProfile { name }) => {
                for device_command in self.activate_profile(&name) {
                    outcome
                        .commands
                        .push(Command::DeviceCommand(device_command));
                }
            }
            Some(BindAction::LaunchProgram { command }) => {
                outcome.commands.push(Command::LaunchProgram(command));
            }
            Some(BindAction::Disable) => {}
            Some(BindAction::Passthrough) | None => {
                self.press_output(code, &mut frame);
                pressed.push(code);
            }
        }

        push_frame(&mut outcome.frames, frame);
        self.held.insert(code, pressed);
    }

    fn on_release(&mut self, code: KeyCode, outcome: &mut Outcome) {
        self.hypershift_held_by.remove(&code);

        let mut frame = Frame::new();
        for output_code in self.held.remove(&code).into_iter().flatten().rev() {
            self.release_output(output_code, &mut frame);
        }
        push_frame(&mut outcome.frames, frame);
    }

    /// Also stops every macro.
    pub fn release_all(&mut self) -> Frame {
        self.playbacks.clear();
        self.thumb_pad = ThumbPad::default();
        self.held.clear();
        self.hypershift_held_by.clear();
        self.output_refcount
            .drain()
            .map(|(code, _)| key_event(code, false))
            .collect()
    }

    fn resolve(&self, code: KeyCode) -> Option<BindAction> {
        let profile = self.config.profiles.get(&self.active_profile)?;
        let name = key_name(code);
        if self.hypershift_active()
            && let Some(action) = profile.hypershift.get(&name)
        {
            return Some(action.clone());
        }
        profile.base.get(&name).cloned()
    }

    fn press_output(&mut self, code: KeyCode, events: &mut Vec<InputEvent>) {
        let count = self.output_refcount.entry(code).or_insert(0);
        if *count == 0 {
            events.push(key_event(code, true));
        }
        *count += 1;
    }

    fn release_output(&mut self, code: KeyCode, events: &mut Vec<InputEvent>) {
        if let Some(count) = self.output_refcount.get_mut(&code) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                events.push(key_event(code, false));
                self.output_refcount.remove(&code);
            }
        }
    }

    /// Re-activating the current profile returns nothing, because auto-switch calls
    /// this on every window change and would flood the device with lighting writes.
    fn activate_profile(&mut self, name: &str) -> Vec<DeviceCommand> {
        if !self.config.profiles.contains_key(name) || name == self.active_profile {
            return Vec::new();
        }
        self.active_profile = name.to_string();
        vec![self.active_lighting_command()]
    }

    pub fn auto_switch_enabled(&self) -> bool {
        self.config.auto_switch
    }

    pub fn profile_for_app(&self, window_class: &str) -> Option<String> {
        if window_class.is_empty() {
            return None;
        }
        self.config
            .profiles
            .values()
            .find(|profile| profile.linked_app.as_deref() == Some(window_class))
            .map(|profile| profile.name.clone())
    }

    pub fn on_focused_app(&mut self, window_class: &str) -> Vec<DeviceCommand> {
        if !self.config.auto_switch {
            return Vec::new();
        }
        match self.profile_for_app(window_class) {
            Some(target) => {
                let switched = target != self.active_profile;
                let device_commands = self.activate_profile(&target);
                if switched {
                    tracing::info!(class = %window_class, profile = %target, "auto-switched profile for focused app");
                }
                device_commands
            }
            None => Vec::new(),
        }
    }

    /// A refused edit changes nothing.
    pub fn edit(&mut self, edit: Edit) -> Result<Vec<DeviceCommand>, Refusal> {
        if self.invalid_settings.is_some() {
            return Err(Refusal::SettingsInvalid);
        }
        let edit = check_key_names(edit)?;
        let active = self.active_profile.as_str();
        let mut new_active_name = None;
        let sets_light = match &edit {
            Edit::DeleteProfile { name } if name == active => {
                return Err(Refusal::ActiveProfile { name: name.clone() });
            }
            Edit::RenameProfile { name, new_name } if name == active => {
                new_active_name = Some(new_name.clone());
                false
            }
            Edit::SetEffect { profile, .. } | Edit::SetBrightness { profile, .. } => {
                profile == active
            }
            Edit::ImportProfile { profile, .. } => profile.name == active,
            _ => false,
        };

        let previous = self.config.clone();
        self.config.apply(edit)?;
        if let Some(name) = new_active_name {
            self.active_profile = name;
        }
        self.send_actuation_points(Some(&previous.analog));
        if !sets_light {
            return Ok(Vec::new());
        }

        let lighting = self.active_lighting();
        let command = match previous.profiles[&self.active_profile].lighting == lighting {
            // Choosing the same light again is how a user repairs a keypad that shows another.
            true => DeviceCommand::ApplyLighting(lighting),
            false => DeviceCommand::UpdateLighting(lighting),
        };
        Ok(vec![command])
    }

    pub fn select_profile(&mut self, name: &str) -> Result<Vec<DeviceCommand>, Refusal> {
        if self.invalid_settings.is_some() {
            return Err(Refusal::SettingsInvalid);
        }
        if !self.config.profiles.contains_key(name) {
            return Err(Refusal::NoSuchProfile { name: name.into() });
        }
        Ok(self.activate_profile(name))
    }

    /// Back to the last saved config.
    pub fn discard(&mut self) -> Result<Vec<DeviceCommand>, Refusal> {
        if self.invalid_settings.is_some() {
            return Err(Refusal::SettingsInvalid);
        }
        let previous = std::mem::replace(&mut self.config, self.saved.clone());
        self.send_actuation_points(Some(&previous.analog));
        if !self.config.profiles.contains_key(&self.active_profile) {
            self.active_profile = self.config.default_profile.clone();
        }
        // The keypad may still show a discarded colour.
        Ok(vec![self.active_lighting_command()])
    }

    pub fn state(&self) -> DaemonState {
        let has_pressure = self.analog_link.is_some();
        let is_attached = self.keypad.presence == KeypadPresence::Attached;
        let mut problems = self.problems.clone();
        if self.config.input_mode == InputMode::Analog && is_attached && !has_pressure {
            problems.push(Problem::NoPressure);
        }

        DaemonState {
            settings: match &self.invalid_settings {
                Some(InvalidSettings { line, reason }) => Settings::Invalid {
                    line: *line,
                    reason: reason.clone(),
                },
                None => Settings::Loaded(Box::new(self.config.clone())),
            },
            unsaved: self.config != self.saved,
            active_profile: self.active_profile.clone(),
            keypad: KeypadState {
                has_pressure,
                ..self.keypad.clone()
            },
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

fn key_name(code: KeyCode) -> String {
    format!("{code:?}")
}

/// Pressing or releasing a key that something else still holds changes nothing.
fn push_frame(frames: &mut Vec<Frame>, frame: Frame) {
    if !frame.is_empty() {
        frames.push(frame);
    }
}

pub(crate) fn parse_key(name: &str) -> Option<KeyCode> {
    name.parse::<KeyCode>().ok()
}

/// Unknown keys are refused: playback skips unknown steps, so a mistyped release would leave its key
/// down. Binds are stored under the name that a pressed key is looked up by, because evdev has aliases.
fn check_key_names(mut edit: Edit) -> Result<Edit, Refusal> {
    let canonical_name = |name: &str| match parse_key(name) {
        Some(code) => Ok(key_name(code)),
        None => Err(Refusal::UnknownKey { name: name.into() }),
    };
    let check_macro = |definition: &Macro| {
        definition.steps.iter().try_for_each(|step| match step {
            MacroStep::Press { key_name } | MacroStep::Release { key_name } => {
                canonical_name(key_name).map(drop)
            }
            MacroStep::Delay { .. } => Ok(()),
        })
    };

    match &mut edit {
        Edit::SetBind { key_name, .. } => *key_name = canonical_name(key_name)?,
        Edit::SetMacro { r#macro } => check_macro(r#macro)?,
        Edit::SetActuation { keys } => {
            for step in keys.iter().filter_map(|key| key.second_step.as_ref()) {
                canonical_name(&step.key_name)?;
            }
        }
        Edit::ImportProfile {
            profile, macros, ..
        } => {
            macros.iter().try_for_each(check_macro)?;
            for layer in [Layer::Base, Layer::Hypershift] {
                // Two spellings of one key would silently drop one of the actions.
                let mut spellings = BTreeMap::new();
                for (spelling, action) in std::mem::take(profile.layer_mut(layer)) {
                    let name = canonical_name(&spelling)?;
                    if let Some(first) = spellings.insert(name.clone(), spelling.clone()) {
                        return Err(Refusal::AmbiguousKey {
                            first,
                            second: spelling,
                        });
                    }
                    profile.layer_mut(layer).insert(name, action);
                }
            }
        }
        _ => {}
    }
    Ok(edit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_thread::input_channel;
    use evdev::EventType;
    use std::collections::BTreeMap;
    use tartarust_ipc::{Actuation, Effect, Profile, Rgb, SecondStep};

    impl Engine {
        fn key(&mut self, code: KeyCode, value: i32) -> Outcome {
            self.handle_key(code, value, Instant::now())
        }
    }

    fn config_with(default: &str, profiles: Vec<Profile>) -> Config {
        let profiles = profiles
            .into_iter()
            .map(|profile| (profile.name.clone(), profile))
            .collect();
        Config {
            default_profile: default.to_string(),
            auto_switch: true,
            tray: true,
            input_mode: InputMode::Digital,
            analog: AnalogConfig::default(),
            profiles,
            macros: BTreeMap::new(),
        }
    }

    fn layered_config(
        base_binds: Vec<(&str, BindAction)>,
        hypershift_binds: Vec<(&str, BindAction)>,
    ) -> Config {
        let mut profile = Profile::new("default");
        for (key_name, action) in base_binds {
            profile.base.insert(key_name.to_string(), action);
        }
        for (key_name, action) in hypershift_binds {
            profile.hypershift.insert(key_name.to_string(), action);
        }
        config_with("default", vec![profile])
    }

    fn key_action(names: &[&str]) -> BindAction {
        BindAction::Key {
            keys: names.iter().map(|name| name.to_string()).collect(),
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
    fn autorepeat_swallowed() {
        let mut engine = Engine::new(layered_config(vec![], vec![]));
        engine.key(KeyCode::KEY_A, 1);
        assert!(engine.key(KeyCode::KEY_A, 2).frames.is_empty());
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
        assert!(engine.hypershift_active());
        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 1)),
            vec![(KeyCode::KEY_F1.0, 1)]
        );
        engine.key(KeyCode::KEY_LEFTALT, 0);
        assert!(!engine.hypershift_active());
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
        let mut first_profile = Profile::new("p1");
        first_profile
            .base
            .insert("KEY_LEFTALT".into(), BindAction::Hypershift);
        first_profile.hypershift.insert(
            "KEY_S".into(),
            BindAction::SwitchProfile { name: "p2".into() },
        );
        let second_profile = Profile::new("p2");
        let mut engine = Engine::new(config_with("p1", vec![first_profile, second_profile]));

        engine.key(KeyCode::KEY_LEFTALT, 1);
        assert!(engine.hypershift_active());
        engine.key(KeyCode::KEY_S, 1);
        assert_eq!(engine.active_profile(), "p2");
        engine.key(KeyCode::KEY_S, 0);
        engine.key(KeyCode::KEY_LEFTALT, 0);
        assert!(
            !engine.hypershift_active(),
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
    fn release_all_emits_key_up_for_every_held_output() {
        let mut engine = Engine::new(layered_config(
            vec![("KEY_A", key_action(&["KEY_LEFTCTRL", "KEY_C"]))],
            vec![],
        ));
        let down = engine.key(KeyCode::KEY_A, 1);
        assert_eq!(
            emitted_keys(&down),
            vec![(KeyCode::KEY_LEFTCTRL.0, 1), (KeyCode::KEY_C.0, 1)]
        );

        let released = engine.release_all();
        let mut emitted = frame_keys(&released);
        emitted.sort();
        assert_eq!(
            emitted,
            vec![(KeyCode::KEY_LEFTCTRL.0, 0), (KeyCode::KEY_C.0, 0)]
        );
        assert!(frame_keys(&engine.release_all()).is_empty());
    }

    #[test]
    fn release_all_emits_one_key_up_per_refcounted_output() {
        let mut engine = Engine::new(layered_config(
            vec![
                ("KEY_Q", key_action(&["KEY_LEFTCTRL", "KEY_A"])),
                ("KEY_W", key_action(&["KEY_LEFTCTRL", "KEY_B"])),
            ],
            vec![],
        ));
        engine.key(KeyCode::KEY_Q, 1);
        engine.key(KeyCode::KEY_W, 1);
        let mut emitted = frame_keys(&engine.release_all());
        emitted.sort();
        let mut expected = vec![
            (KeyCode::KEY_LEFTCTRL.0, 0),
            (KeyCode::KEY_A.0, 0),
            (KeyCode::KEY_B.0, 0),
        ];
        expected.sort();
        assert_eq!(emitted, expected);
    }

    #[test]
    fn bound_switch_profile_emits_lighting_command() {
        let mut first_profile = Profile::new("p1");
        first_profile.base.insert(
            "KEY_A".into(),
            BindAction::SwitchProfile { name: "p2".into() },
        );
        let mut second_profile = Profile::new("p2");
        second_profile.lighting = LightingState {
            effect: Effect::Static {
                color: Rgb::new(255, 0, 0),
            },
            brightness: 100,
        };
        let mut engine = Engine::new(config_with("p1", vec![first_profile, second_profile]));
        let outcome = engine.key(KeyCode::KEY_A, 1);
        assert_eq!(engine.active_profile(), "p2");
        assert!(outcome.commands.iter().any(|command| matches!(
            command,
            Command::DeviceCommand(DeviceCommand::ApplyLighting(lighting)) if lighting.brightness == 100
        )));
    }

    fn thumb_engine(mode: ThumbAxisMode, base_binds: Vec<(&str, BindAction)>) -> Engine {
        let mut profile = Profile::new("default");
        profile.thumb_axis_mode = mode;
        for (key_name, action) in base_binds {
            profile.base.insert(key_name.to_string(), action);
        }
        Engine::new(config_with("default", vec![profile]))
    }

    fn press_up_and_left(engine: &mut Engine, start: Instant) -> Vec<(u16, i32)> {
        let mut keys = emitted_keys(&engine.handle_key(KeyCode::KEY_UP, 1, start));
        let second = start + milliseconds(12);
        keys.extend(emitted_keys(&engine.handle_key(
            KeyCode::KEY_LEFT,
            1,
            second,
        )));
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
                .handle_key(KeyCode::KEY_UP, 0, released_at)
                .frames
                .is_empty()
        );
        let release = engine.handle_key(KeyCode::KEY_LEFT, 0, released_at + milliseconds(5));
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
        engine.handle_key(KeyCode::KEY_UP, 1, start);
        assert_eq!(engine.active_profile(), "default");

        let deadline = engine.next_deadline().unwrap();
        assert_eq!(engine.run_due(deadline).commands.len(), 1);
        assert_eq!(engine.active_profile(), "other");
        assert_eq!(engine.next_deadline(), None);
    }

    fn single_profile_engine() -> Engine {
        Engine::new(config_with("default", vec![Profile::new("default")]))
    }

    fn auto_switch_engine(auto_switch: bool) -> Engine {
        let mut default = Profile::new("default");
        default.linked_app = None;
        let mut game_profile = Profile::new("fps");
        game_profile.linked_app = Some("game".to_string());
        let mut config = config_with("default", vec![default, game_profile]);
        config.auto_switch = auto_switch;
        Engine::new(config)
    }

    #[test]
    fn profile_for_app_matches_linked_app_exactly() {
        let engine = auto_switch_engine(true);
        assert_eq!(engine.profile_for_app("game"), Some("fps".to_string()));
        assert_eq!(engine.profile_for_app("other"), None);
        assert_eq!(engine.profile_for_app(""), None);
        assert_eq!(engine.profile_for_app("Game"), None);
    }

    #[test]
    fn focusing_linked_app_switches_profile() {
        let mut engine = auto_switch_engine(true);
        assert_eq!(engine.active_profile(), "default");
        let commands = engine.on_focused_app("game");
        assert_eq!(engine.active_profile(), "fps");
        assert_eq!(commands.len(), 1);
    }

    #[test]
    fn focusing_unlinked_app_does_not_revert() {
        let mut engine = auto_switch_engine(true);
        engine.select_profile("fps").unwrap();
        assert_eq!(engine.active_profile(), "fps");
        let commands = engine.on_focused_app("some-terminal");
        assert_eq!(engine.active_profile(), "fps", "must not revert to default");
        assert!(commands.is_empty());
    }

    #[test]
    fn refocusing_same_linked_app_is_a_noop() {
        let mut engine = auto_switch_engine(true);
        engine.on_focused_app("game");
        let commands = engine.on_focused_app("game");
        assert!(commands.is_empty(), "re-focus must not re-emit lighting");
    }

    #[test]
    fn auto_switch_disabled_does_nothing() {
        let mut engine = auto_switch_engine(false);
        let commands = engine.on_focused_app("game");
        assert_eq!(engine.active_profile(), "default");
        assert!(commands.is_empty());
    }

    #[test]
    fn a_direction_held_when_the_keypad_was_lost_works_again() {
        let mut engine = single_profile_engine();
        engine.key(KeyCode::KEY_UP, 1);
        engine.detach();
        let press = engine.key(KeyCode::KEY_UP, 1);
        assert_eq!(emitted_keys(&press), vec![(KeyCode::KEY_UP.0, 1)]);
    }

    #[test]
    fn new_stamps_map_keys_onto_profile_and_macro_names() {
        let mut config = layered_config(vec![], vec![]);
        {
            let profile = config.profiles.get_mut("default").unwrap();
            profile.name = String::new();
            profile.linked_app = Some("game".into());
        }
        config.macros.insert(
            "burst".into(),
            Macro {
                name: String::new(),
                steps: vec![],
            },
        );
        let engine = Engine::new(config);
        assert_eq!(engine.profile_for_app("game"), Some("default".to_string()));
        assert_eq!(engine.config.profiles["default"].name, "default");
        assert_eq!(engine.config.macros.get("burst").unwrap().name, "burst");
        assert!(!engine.state().unsaved);
    }

    fn create(name: &str) -> Edit {
        Edit::CreateProfile { name: name.into() }
    }

    fn set_bind(key_name: &str, action: Option<BindAction>) -> Edit {
        Edit::SetBind {
            profile: "default".into(),
            layer: Layer::Base,
            key_name: key_name.into(),
            action,
        }
    }

    fn set_brightness(profile: &str, brightness: u8) -> Edit {
        Edit::SetBrightness {
            profile: profile.into(),
            brightness,
        }
    }

    fn import(profile: Profile, macros: Vec<Macro>, overwrite: bool) -> Edit {
        Edit::ImportProfile {
            profile,
            macros,
            overwrite,
        }
    }

    #[test]
    fn switch_profile_mid_hold_releases_old_layer_action() {
        let mut first_profile = Profile::new("p1");
        first_profile
            .base
            .insert("KEY_A".into(), key_action(&["KEY_1"]));
        let mut second_profile = Profile::new("p2");
        second_profile
            .base
            .insert("KEY_A".into(), key_action(&["KEY_2"]));
        let mut engine = Engine::new(config_with("p1", vec![first_profile, second_profile]));

        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 1)),
            vec![(KeyCode::KEY_1.0, 1)]
        );
        engine.select_profile("p2").unwrap();
        assert_eq!(engine.active_profile(), "p2");
        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 0)),
            vec![(KeyCode::KEY_1.0, 0)]
        );
    }

    #[test]
    fn a_new_bind_works_at_once_under_any_name_of_its_key() {
        let mut engine = single_profile_engine();
        // Both names are evdev code 372.
        let bind = set_bind("KEY_ZOOM", Some(key_action(&["KEY_F1"])));
        engine.edit(bind).unwrap();
        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_FULL_SCREEN, 1)),
            vec![(KeyCode::KEY_F1.0, 1)]
        );
    }

    #[test]
    fn unknown_keys_are_refused_everywhere() {
        let bad_macro = Macro {
            name: "bad".into(),
            steps: vec![MacroStep::Press {
                key_name: "KEY_TPYO".into(),
            }],
        };
        let mut bad_profile = Profile::new("fresh");
        bad_profile
            .hypershift
            .insert("KEY_TPYO".into(), BindAction::Disable);
        let actuation = Actuation {
            index: 5,
            actuation_point: 0x40,
            release_point: 0x30,
            second_step: Some(SecondStep {
                actuation_point: 0xC0,
                key_name: "KEY_TPYO".into(),
            }),
        };
        let edits = [
            set_bind("KEY_TPYO", None),
            Edit::SetMacro {
                r#macro: bad_macro.clone(),
            },
            Edit::SetActuation {
                keys: vec![actuation],
            },
            import(bad_profile, vec![], false),
            import(Profile::new("fresh"), vec![bad_macro], false),
        ];

        let mut engine = single_profile_engine();
        let before = engine.state();
        for edit in edits {
            let refusal = Refusal::UnknownKey {
                name: "KEY_TPYO".into(),
            };
            assert_eq!(engine.edit(edit), Err(refusal));
        }
        assert_eq!(engine.state(), before);
    }

    #[test]
    fn an_import_with_two_names_for_one_key_is_refused() {
        let mut profile = Profile::new("fresh");
        for key_name in ["KEY_ZOOM", "KEY_FULL_SCREEN"] {
            profile.base.insert(key_name.into(), BindAction::Disable);
        }
        assert!(matches!(
            single_profile_engine().edit(import(profile, vec![], false)),
            Err(Refusal::AmbiguousKey { .. })
        ));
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
        let mut incoming = Profile::new("default");
        incoming
            .base
            .insert("KEY_A".into(), key_action(&["KEY_F5"]));
        incoming.lighting.brightness = 9;

        let commands = engine.edit(import(incoming.clone(), vec![], true)).unwrap();
        assert_eq!(commands, [DeviceCommand::UpdateLighting(incoming.lighting)]);
        let down = engine.key(KeyCode::KEY_A, 1);
        assert_eq!(emitted_keys(&down), vec![(KeyCode::KEY_F5.0, 1)]);
    }

    #[test]
    fn the_active_profile_keeps_its_place() {
        let mut engine = single_profile_engine();
        engine.edit(create("other")).unwrap();
        engine.select_profile("other").unwrap();
        assert_eq!(
            engine.edit(Edit::DeleteProfile {
                name: "other".into()
            }),
            Err(Refusal::ActiveProfile {
                name: "other".into()
            })
        );
        let rename = Edit::RenameProfile {
            name: "other".into(),
            new_name: "new".into(),
        };
        engine.edit(rename).unwrap();
        assert_eq!(engine.active_profile(), "new");
        assert!(engine.select_profile("other").is_err());
    }

    #[test]
    fn only_changed_actuation_points_are_sent() {
        let mut config = config_with("default", vec![Profile::new("default")]);
        config.input_mode = InputMode::Analog;
        let mut engine = Engine::new(config);
        let (input, input_receiver) = input_channel().unwrap();
        engine.attach(None, None, Some(AnalogLink { input }));
        assert!(engine.state().keypad.has_pressure);
        assert_eq!(input_receiver.messages.try_iter().count(), 20);

        let actuation = Actuation {
            index: 5,
            actuation_point: 0x40,
            release_point: 0x30,
            second_step: None,
        };
        let keys = vec![actuation];
        engine.edit(Edit::SetActuation { keys }).unwrap();
        for expected_point in [0x40, 0x60] {
            let sent: Vec<InputMessage> = input_receiver.messages.try_iter().collect();
            let [InputMessage::Actuation(update)] = &sent[..] else {
                panic!("expected one update");
            };
            assert_eq!(update.index, 5);
            assert_eq!(update.settings.actuation_point, expected_point);
            engine.discard().unwrap();
        }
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
        engine.select_profile("scratch").unwrap();
        assert!(engine.state().unsaved);
        assert_eq!(engine.discard().unwrap(), [saved_light]);
        assert_eq!(engine.state(), before);
    }

    #[test]
    fn unsaved_means_different_from_what_is_on_disk() {
        let mut engine = single_profile_engine();
        assert!(!engine.state().unsaved);
        engine
            .edit(set_bind("KEY_A", Some(BindAction::Disable)))
            .unwrap();
        assert!(engine.state().unsaved);
        engine.edit(set_bind("KEY_A", None)).unwrap();
        assert!(!engine.state().unsaved, "undone by hand");

        engine
            .edit(set_bind("KEY_A", Some(BindAction::Disable)))
            .unwrap();
        let written = engine.config_snapshot();
        engine.edit(set_bind("KEY_A", None)).unwrap();
        engine.mark_saved(written);
        assert!(engine.state().unsaved, "edited while the save ran");
    }

    #[test]
    fn a_broken_config_file_is_left_alone() {
        let mut engine = single_profile_engine();
        engine.invalid_settings = Some(InvalidSettings {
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
            let mut config = config_with("default", vec![Profile::new("default")]);
            config.input_mode = input_mode;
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
    fn macro_engine() -> Engine {
        let press = |key_name: &str| MacroStep::Press {
            key_name: key_name.into(),
        };
        let release = |key_name: &str| MacroStep::Release {
            key_name: key_name.into(),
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
            .profiles
            .insert("other".into(), Profile::new("other"));
        for (key_name, macro_name, steps) in macros {
            let name = macro_name.to_string();
            let action = BindAction::Macro { name: name.clone() };
            config
                .profiles
                .get_mut("default")
                .unwrap()
                .base
                .insert(key_name.into(), action);
            config.macros.insert(name.clone(), Macro { name, steps });
        }
        Engine::new(config)
    }

    fn due_keys(engine: &mut Engine, now: Instant) -> Vec<(u16, i32)> {
        emitted_keys(&engine.run_due(now))
    }

    #[test]
    fn other_keys_work_while_a_macro_waits() {
        let mut engine = macro_engine();
        let start = Instant::now();
        let started = engine.handle_key(KeyCode::KEY_1, 1, start);
        assert_eq!(emitted_keys(&started), vec![(KeyCode::KEY_LEFTCTRL.0, 1)]);
        assert_eq!(engine.next_deadline(), Some(start + milliseconds(100)));

        let press = engine.handle_key(KeyCode::KEY_W, 1, start + milliseconds(20));
        assert_eq!(emitted_keys(&press), vec![(KeyCode::KEY_W.0, 1)]);
        assert!(due_keys(&mut engine, start + milliseconds(99)).is_empty());
        assert_eq!(
            due_keys(&mut engine, start + milliseconds(100)),
            vec![(KeyCode::KEY_C.0, 1)]
        );

        let release = engine.handle_key(KeyCode::KEY_W, 0, start + milliseconds(150));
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
        engine.handle_key(KeyCode::KEY_1, 1, start);
        engine.handle_key(KeyCode::KEY_1, 0, start);
        engine.run_due(start + milliseconds(100));
        engine.select_profile("other").unwrap();

        let stopped = engine.handle_key(KeyCode::KEY_1, 1, start + milliseconds(150));
        assert_eq!(
            emitted_keys(&stopped),
            vec![(KeyCode::KEY_C.0, 0), (KeyCode::KEY_LEFTCTRL.0, 0)]
        );
        assert_eq!(engine.next_deadline(), None);

        let released = engine.handle_key(KeyCode::KEY_1, 0, start + milliseconds(160));
        assert!(released.frames.is_empty());
        let pressed = engine.handle_key(KeyCode::KEY_1, 1, start + milliseconds(170));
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
        engine.handle_key(KeyCode::KEY_1, 1, start);
        let second = engine.handle_key(KeyCode::KEY_2, 1, start + milliseconds(50));
        assert!(second.frames.is_empty(), "Ctrl is already down");
        let finger = engine.handle_key(KeyCode::KEY_LEFTCTRL, 1, start + milliseconds(60));
        assert!(finger.frames.is_empty());

        let first_macro_over = due_keys(&mut engine, start + milliseconds(300));
        assert!(!first_macro_over.contains(&(KeyCode::KEY_LEFTCTRL.0, 0)));
        let second_macro_over = due_keys(&mut engine, start + milliseconds(350));
        assert!(second_macro_over.is_empty(), "the finger still holds Ctrl");
        let released = engine.handle_key(KeyCode::KEY_LEFTCTRL, 0, start + milliseconds(400));
        assert_eq!(emitted_keys(&released), vec![(KeyCode::KEY_LEFTCTRL.0, 0)]);
    }

    #[test]
    fn a_macro_that_forgets_a_release_leaves_nothing_down() {
        let mut engine = macro_engine();
        let start = Instant::now();
        engine.handle_key(KeyCode::KEY_3, 1, start);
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
            KeyCode::KEY_LEFTCTRL,
            KeyCode::KEY_LEFTALT,
            KeyCode::KEY_UP,
            KeyCode::KEY_LEFT,
            KeyCode::KEY_RIGHT,
        ];
        let diagonals = thumb_pad::DIAGONALS.map(|(diagonal, _)| diagonal);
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
                let profile = ["default", "other"][pick(2)].to_string();
                match pick(20) {
                    0 => {
                        engine.select_profile(&profile).unwrap();
                    }
                    1 => {
                        let bind = Edit::SetBind {
                            profile,
                            layer: [Layer::Base, Layer::Hypershift][pick(2)],
                            key_name: key_name([key, diagonals[pick(4)]][pick(2)]),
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
                    3 if pick(5) == 0 => {
                        keyboard.write(&[engine.detach()], &history);
                        assert!(keyboard.down.is_empty(), "{history}");
                    }
                    _ => {
                        let outcome = engine.handle_key(key, pick(2) as i32, now);
                        keyboard.write(&outcome.frames, &history);
                    }
                }
            }

            for key in keys {
                keyboard.write(&engine.handle_key(key, 0, now).frames, "the last releases");
            }
            keyboard.write(
                &engine.run_due(now + milliseconds(10_000)).frames,
                "the last macros",
            );
            assert!(keyboard.down.is_empty(), "seed {seed}: {:?}", keyboard.down);
            assert!(!engine.hypershift_active(), "seed {seed}");
        }
    }
}
