//! Decides what the keypad does: which profile is active, what its keys type and how it lights up.

use std::time::Instant;

use tartarust_ipc::config::{AnalogConfig, Config, InputMode};
use tartarust_ipc::model::LightingState;
use tartarust_ipc::{DaemonState, Edit, KeypadPresence, KeypadState, Problem, Refusal};
use tartarust_protocol::control::GridKey;

use crate::actuator::ActuationUpdate;
use crate::controls::{ControlEvent, LinkKind};
use crate::device::DeviceCommand;
use crate::input_thread::InputMessage;
use crate::key_delay::KeyDelayHistogram;
use crate::key_machine::{Frame, KeyCommand, KeyMachine, KeyOutcome, Keymap};
use crate::link::AnalogLink;
use crate::settings::SettingsStore;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    DeviceCommand(DeviceCommand),
    LaunchProgram(Vec<String>),
}

#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub frames: Vec<Frame>,
    pub commands: Vec<Command>,
}

pub struct Engine {
    pub settings: SettingsStore,
    keys: KeyMachine,
    /// Not `default_profile`, which is the profile at the start and is saved.
    active_profile: String,

    keypad: KeypadState,
    analog_link: Option<AnalogLink>,
    problems: Vec<Problem>,
    pub key_delays: KeyDelayHistogram,
}

impl Engine {
    pub fn new(config: Config) -> Self {
        Engine {
            active_profile: config.default_profile.clone(),
            settings: SettingsStore::new(config),
            keys: KeyMachine::default(),
            keypad: KeypadState::default(),
            analog_link: None,
            problems: Vec::new(),
            key_delays: KeyDelayHistogram::default(),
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

    /// No key-up will arrive from the keypad any more, so its keys go up.
    pub fn detach(&mut self) -> Frame {
        self.keypad = KeypadState::default();
        self.analog_link = None;
        self.keys.release_link(LinkKind::Keypad)
    }

    /// Sends those that differ from `previous`.
    fn send_actuation_points(&self, previous: Option<&AnalogConfig>) {
        let Some(link) = &self.analog_link else {
            return;
        };
        for (index_text, settings) in &self.settings.live().analog.keys {
            if previous.is_some_and(|previous| previous.keys.get(index_text) == Some(settings)) {
                continue;
            }
            let Some(key) = index_text.parse().ok().and_then(GridKey::at) else {
                tracing::warn!(index = %index_text, "no key has this pressure byte; skipping");
                continue;
            };
            link.input.send(InputMessage::Actuation(ActuationUpdate {
                key,
                settings: settings.clone(),
            }));
        }
    }

    pub fn active_profile(&self) -> &str {
        &self.active_profile
    }

    fn active_lighting(&self) -> LightingState {
        self.settings.live().profiles[&self.active_profile]
            .lighting
            .clone()
    }

    pub fn active_lighting_command(&self) -> DeviceCommand {
        DeviceCommand::ApplyLighting(self.active_lighting())
    }

    pub fn on_control(&mut self, event: ControlEvent, now: Instant) -> Outcome {
        let keymap = Keymap::new(self.settings.live(), &self.active_profile);
        let outcome = self.keys.on_control(event, now, keymap);
        self.run_key_commands(outcome)
    }

    /// [`Engine::run_due`] has to be called then.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.keys.next_deadline()
    }

    pub fn run_due(&mut self, now: Instant) -> Outcome {
        let keymap = Keymap::new(self.settings.live(), &self.active_profile);
        let outcome = self.keys.run_due(now, keymap);
        self.run_key_commands(outcome)
    }

    fn run_key_commands(&mut self, outcome: KeyOutcome) -> Outcome {
        let mut commands = Vec::new();
        for command in outcome.commands {
            match command {
                KeyCommand::SwitchProfile(name) => {
                    let device_commands = self.activate_profile(&name);
                    commands.extend(device_commands.into_iter().map(Command::DeviceCommand));
                }
                KeyCommand::LaunchProgram(command_line) => {
                    commands.push(Command::LaunchProgram(command_line));
                }
            }
        }
        Outcome {
            frames: outcome.frames,
            commands,
        }
    }

    /// Re-activating the current profile returns nothing, because auto-switch calls
    /// this on every window change and would flood the device with lighting writes.
    fn activate_profile(&mut self, name: &str) -> Vec<DeviceCommand> {
        if !self.settings.live().profiles.contains_key(name) || name == self.active_profile {
            return Vec::new();
        }
        self.active_profile = name.to_string();
        vec![self.active_lighting_command()]
    }

    fn profile_for_app(&self, window_class: &str) -> Option<String> {
        if window_class.is_empty() {
            return None;
        }
        self.settings
            .live()
            .profiles
            .values()
            .find(|profile| profile.linked_app.as_deref() == Some(window_class))
            .map(|profile| profile.name.clone())
    }

    pub fn on_focused_app(&mut self, window_class: &str) -> Vec<DeviceCommand> {
        if !self.settings.live().auto_switch {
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
        self.settings.check()?;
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

        let previous = self.settings.edit(edit)?;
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
        self.settings.check()?;
        if !self.settings.live().profiles.contains_key(name) {
            return Err(Refusal::NoSuchProfile { name: name.into() });
        }
        Ok(self.activate_profile(name))
    }

    /// Back to the last saved config.
    pub fn discard(&mut self) -> Result<Vec<DeviceCommand>, Refusal> {
        let previous = self.settings.discard()?;
        self.send_actuation_points(Some(&previous.analog));
        let config = self.settings.live();
        if !config.profiles.contains_key(&self.active_profile) {
            self.active_profile = config.default_profile.clone();
        }
        // The keypad may still show a discarded colour.
        Ok(vec![self.active_lighting_command()])
    }

    pub fn state(&self) -> DaemonState {
        let has_pressure = self.analog_link.is_some();
        let is_attached = self.keypad.presence == KeypadPresence::Attached;
        let is_analog = self.settings.live().input_mode == InputMode::Analog;
        let mut problems = self.problems.clone();
        if is_analog && is_attached && !has_pressure {
            problems.push(Problem::NoPressure);
        }

        DaemonState {
            settings: self.settings.state(),
            unsaved: self.settings.is_unsaved(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::{HoldKey, Stage, key_name, keypad_control};
    use crate::input_thread::input_channel;
    use crate::settings::InvalidSettings;
    use evdev::{EventType, KeyCode};
    use std::collections::BTreeMap;
    use tartarust_ipc::{
        Actuation, BindAction, Effect, Layer, Macro, MacroStep, Profile, Rgb, SecondStep, Settings,
        ThumbAxisMode,
    };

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

    fn deep_press(code: KeyCode, is_down: bool) -> ControlEvent {
        let control = keypad_control(code).expect("a key of the keypad");
        let key = HoldKey {
            stage: Stage::Second,
            ..HoldKey::keypad(control)
        };
        ControlEvent { key, is_down }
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
        assert!(engine.keys.is_hypershift_held());
        engine.key(KeyCode::KEY_S, 1);
        assert_eq!(engine.active_profile(), "p2");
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
        assert_eq!(engine.settings.live().profiles["default"].name, "default");
        assert_eq!(
            engine.settings.live().macros.get("burst").unwrap().name,
            "burst"
        );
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

    /// Key 06, whose place the config calls KEY_ZOOM, has its bind under another name of that key.
    #[test]
    fn a_renamed_grid_key_keeps_its_bind() {
        let mut config = layered_config(vec![], vec![]);
        let tab = config.analog.keys.get_mut("5").unwrap();
        tab.key_name = "KEY_ZOOM".into();
        let mut engine = Engine::new(config);
        let unbound = engine.key(KeyCode::KEY_TAB, 1);
        assert_eq!(emitted_keys(&unbound), vec![(KeyCode::KEY_ZOOM.0, 1)]);
        engine.key(KeyCode::KEY_TAB, 0);

        let bind = set_bind("KEY_FULL_SCREEN", Some(key_action(&["KEY_F1"])));
        engine.edit(bind).unwrap();
        let bound = engine.key(KeyCode::KEY_TAB, 1);
        assert_eq!(emitted_keys(&bound), vec![(KeyCode::KEY_F1.0, 1)]);
    }

    #[test]
    fn easing_a_deep_press_does_not_lift_a_held_shift() {
        let mut config = layered_config(vec![], vec![]);
        let tab = config.analog.keys.get_mut("5").unwrap();
        tab.second_action = Some("KEY_LEFTSHIFT".into());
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
            assert_eq!(update.key.index(), 5);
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
        let written = engine.settings.to_save().unwrap();
        engine.edit(set_bind("KEY_A", None)).unwrap();
        engine.settings.mark_saved(written);
        assert!(engine.state().unsaved, "edited while the save ran");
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
    /// KEY_5 is Ctrl, and a deep press of KEY_A adds Shift.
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
        let profile = config.profiles.get_mut("default").unwrap();
        profile
            .base
            .insert("KEY_5".into(), key_action(&["KEY_LEFTCTRL"]));
        let deep_key = config.analog.keys.get_mut("11").unwrap();
        deep_key.second_action = Some("KEY_LEFTSHIFT".into());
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
        engine.select_profile("other").unwrap();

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
        let diagonals = ["KEY_HOME", "KEY_END", "KEY_PAGEUP", "KEY_PAGEDOWN"];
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
                            key_name: [key_name(key), diagonals[pick(4)].into()][pick(2)].clone(),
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
