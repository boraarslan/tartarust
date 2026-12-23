use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use evdev::{InputEvent, KeyCode, KeyEvent};

use tartarust_ipc::model::{
    BindAction, Layer, LightingState, Macro, MacroStep, Profile, ThumbAxisMode,
};
use tartarust_ipc::{
    DaemonStatus, DeviceInfo, PROTOCOL_VERSION, ProfileList, ProfileSummary, Request, Response,
};

use crate::analog_source::ActuationUpdate;
use crate::device::DeviceCommand;
use crate::input_thread::InputMessage;
use crate::key_delay::KeyDelayHistogram;
use crate::link::AnalogLink;
use crate::macros::{MacroEvent, Playback, Progress};
use crate::state::{AnalogConfig, AnalogKey, Config, InputMode};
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

pub struct Engine {
    profiles: std::collections::BTreeMap<String, Profile>,
    macros: std::collections::BTreeMap<String, Macro>,
    /// Persisted as `default_profile`. Kept apart from `active_profile` so that
    /// runtime switches do not change the startup profile on disk.
    configured_default: String,
    active_profile: String,
    auto_switch: bool,
    tray: bool,
    input_mode: InputMode,
    analog: AnalogConfig,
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

    device_info: DeviceInfo,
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
            configured_default: config.default_profile,
            auto_switch: config.auto_switch,
            tray: config.tray,
            input_mode: config.input_mode,
            analog: config.analog,
            saved,
            profiles: config.profiles,
            macros: config.macros,
            hypershift_held_by: std::collections::HashSet::new(),
            held: HashMap::new(),
            output_refcount: HashMap::new(),
            playbacks: Vec::new(),
            thumb_pad: ThumbPad::default(),
            device_info: DeviceInfo {
                firmware: None,
                serial: None,
                connected: false,
            },
            key_delays: KeyDelayHistogram::default(),
            analog_link: None,
        }
    }

    pub fn attach(&mut self, device_info: DeviceInfo, analog: Option<AnalogLink>) {
        self.device_info = device_info;
        self.analog_link = analog;
        self.send_actuation_points();
    }

    /// No key-up will arrive any more, so all keys go up.
    pub fn detach(&mut self) -> Frame {
        self.device_info.connected = false;
        self.analog_link = None;
        self.release_all()
    }

    fn send_actuation_points(&self) {
        let Some(link) = &self.analog_link else {
            return;
        };
        for (index_text, analog_key) in &self.analog.keys {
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
        self.profiles
            .get(&self.active_profile)
            .map(|profile| profile.thumb_axis_mode)
            .unwrap_or_default()
    }

    pub fn hypershift_active(&self) -> bool {
        !self.hypershift_held_by.is_empty()
    }

    pub fn config_snapshot(&self) -> Config {
        Config {
            default_profile: self.configured_default.clone(),
            auto_switch: self.auto_switch,
            tray: self.tray,
            input_mode: self.input_mode,
            analog: self.analog.clone(),
            profiles: self.profiles.clone(),
            macros: self.macros.clone(),
        }
    }

    /// Takes what was written, because edits can arrive while a save runs.
    pub fn mark_saved(&mut self, written: Config) {
        self.saved = written;
    }

    pub fn is_dirty(&self) -> bool {
        self.configured_default != self.saved.default_profile
            || self.auto_switch != self.saved.auto_switch
            || self.tray != self.saved.tray
            || self.input_mode != self.saved.input_mode
            || self.analog != self.saved.analog
            || self.profiles != self.saved.profiles
            || self.macros != self.saved.macros
    }

    pub fn active_lighting_command(&self) -> DeviceCommand {
        let lighting = self
            .profiles
            .get(&self.active_profile)
            .map(|profile| profile.lighting.clone())
            .unwrap_or_default();
        DeviceCommand::ApplyLighting(lighting)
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
            Some(BindAction::Macro { name }) => match self.macros.get(&name) {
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
        let profile = self.profiles.get(&self.active_profile)?;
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
        if !self.profiles.contains_key(name) || name == self.active_profile {
            return Vec::new();
        }
        self.active_profile = name.to_string();
        vec![self.active_lighting_command()]
    }

    pub fn auto_switch_enabled(&self) -> bool {
        self.auto_switch
    }

    pub fn profile_for_app(&self, window_class: &str) -> Option<String> {
        if window_class.is_empty() {
            return None;
        }
        self.profiles
            .values()
            .find(|profile| profile.linked_app.as_deref() == Some(window_class))
            .map(|profile| profile.name.clone())
    }

    pub fn on_focused_app(&mut self, window_class: &str) -> Vec<DeviceCommand> {
        if !self.auto_switch {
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

    pub fn apply(
        &mut self,
        request: Request,
        daemon_version: &str,
    ) -> (Response, Vec<DeviceCommand>) {
        match request {
            Request::Ping => (Response::Pong, vec![]),
            Request::GetStatus => (
                Response::Status(DaemonStatus {
                    protocol_version: PROTOCOL_VERSION,
                    daemon_version: daemon_version.to_string(),
                    device_connected: self.device_info.connected,
                    active_profile: self.active_profile.clone(),
                    default_profile: self.configured_default.clone(),
                    auto_switch: self.auto_switch,
                    unsaved_changes: self.is_dirty(),
                }),
                vec![],
            ),
            Request::GetDeviceInfo => (Response::DeviceInfo(self.device_info.clone()), vec![]),
            Request::GetKeyDelays => (Response::KeyDelays(self.key_delays.summary()), vec![]),
            Request::ListProfiles => {
                let profiles = self
                    .profiles
                    .values()
                    .map(|profile| ProfileSummary {
                        name: profile.name.clone(),
                        linked_app: profile.linked_app.clone(),
                    })
                    .collect();
                (
                    Response::Profiles(ProfileList {
                        profiles,
                        active: self.active_profile.clone(),
                    }),
                    vec![],
                )
            }
            Request::GetProfile { name } => match self.profiles.get(&name) {
                Some(profile) => (Response::Profile(profile.clone()), vec![]),
                None => (error_response(format!("no such profile: {name}")), vec![]),
            },
            Request::CreateProfile { name } => self.create_profile(name),
            Request::DuplicateProfile {
                source_name,
                new_name,
            } => self.duplicate_profile(source_name, new_name),
            Request::RenameProfile {
                current_name,
                new_name,
            } => self.rename_profile(current_name, new_name),
            Request::DeleteProfile { name } => self.delete_profile(name),
            Request::SwitchProfile { name } => self.switch_profile(name),
            Request::SetProfileLinkedApp { name, linked_app } => {
                self.set_profile_linked_app(name, linked_app)
            }
            Request::SetDefaultProfile { name } => self.set_default_profile(name),
            // The engine thread passes a save on before it gets here, and the IPC server
            // ends the daemon once the client has its answer.
            Request::SaveProfile { .. } | Request::Shutdown => (Response::Ack, vec![]),
            Request::DiscardChanges => self.discard_changes(),
            Request::SetThumbAxisMode { profile, mode } => self.set_thumb_axis_mode(profile, mode),
            Request::ExportProfile { name } => self.export_profile(name),
            Request::ImportProfile {
                profile,
                macros,
                rename,
                overwrite,
            } => self.import_profile(profile, macros, rename, overwrite),
            Request::SetBind {
                profile,
                layer,
                key_name: bound_key_name,
                action,
            } => self.set_bind(profile, layer, bound_key_name, action),
            Request::GetLighting { profile } => self.get_lighting(profile),
            Request::SetLighting { profile, lighting } => self.set_lighting(profile, lighting),
            Request::SetBrightness { level } => self.set_brightness(level),
            Request::ListMacros => (
                Response::Macros {
                    names: self.macros.keys().cloned().collect(),
                },
                vec![],
            ),
            Request::GetMacro { name } => match self.macros.get(&name) {
                Some(definition) => (Response::Macro(definition.clone()), vec![]),
                None => (error_response(format!("no such macro: {name}")), vec![]),
            },
            Request::SaveMacro { r#macro } => match validate_macro(&r#macro) {
                Err(message) => (error_response(message), vec![]),
                Ok(()) => {
                    self.macros.insert(r#macro.name.clone(), r#macro);
                    (Response::Ack, vec![])
                }
            },
            Request::DeleteMacro { name } => {
                if self.macros.remove(&name).is_some() {
                    (Response::Ack, vec![])
                } else {
                    (error_response(format!("no such macro: {name}")), vec![])
                }
            }
            Request::SetAutoSwitch { enabled } => {
                self.auto_switch = enabled;
                (Response::Ack, vec![])
            }
            Request::GetAnalogState => (self.analog_state(), vec![]),
            Request::SetActuation {
                index,
                actuation_point,
                release_point,
                second_actuation_point,
                second_action,
            } => self.set_actuation(
                index,
                actuation_point,
                release_point,
                second_actuation_point,
                second_action,
            ),
        }
    }

    fn analog_state(&self) -> Response {
        let (analog_active, pressures) = match self.analog_link.as_ref().map(|link| &link.snapshot)
        {
            Some(snapshot) if snapshot.is_active() => (true, snapshot.pressures()),
            _ => (false, Vec::new()),
        };

        let keys = self
            .analog
            .keys
            .iter()
            .filter_map(|(index_text, analog_key)| {
                // Entries the actuator cannot fire are not reported, and clients
                // may index `pressures` by the reported index.
                let index = index_text.parse::<u8>().ok()?;
                if (index as usize) >= tartarust_protocol::ANALOG_KEY_COUNT {
                    return None;
                }
                Some(tartarust_ipc::AnalogKeyConfig {
                    index,
                    key_name: analog_key.key_name.clone(),
                    actuation_point: analog_key.actuation_point,
                    release_point: analog_key.release_point,
                    second_actuation_point: analog_key.second_actuation_point,
                    second_action: analog_key.second_action.clone(),
                })
            })
            .collect();

        Response::AnalogState(tartarust_ipc::AnalogState {
            analog_active,
            pressures,
            keys,
        })
    }

    fn set_actuation(
        &mut self,
        index: u8,
        actuation_point: u8,
        release_point: u8,
        second_actuation_point: Option<u8>,
        second_action: Option<String>,
    ) -> (Response, Vec<DeviceCommand>) {
        if (index as usize) >= tartarust_protocol::ANALOG_KEY_COUNT {
            return (
                error_response(format!(
                    "analog index {index} out of range (0..{})",
                    tartarust_protocol::ANALOG_KEY_COUNT
                )),
                vec![],
            );
        }

        let primary_key_name = match self.analog.keys.get(&index.to_string()) {
            Some(existing) => existing.key_name.clone(),
            None => {
                return (
                    error_response(format!(
                        "analog index {index} is not configured; map it in the config first"
                    )),
                    vec![],
                );
            }
        };
        if second_actuation_point.is_some() != second_action.is_some() {
            return (
                error_response(
                    "second_actuation_point and second_action must be set together".into(),
                ),
                vec![],
            );
        }
        if let Some(name) = &second_action
            && parse_key(name).is_none()
        {
            return (
                error_response(format!("unknown second_action key: {name}")),
                vec![],
            );
        }

        let new_key = AnalogKey {
            key_name: primary_key_name,
            actuation_point,
            release_point,
            second_actuation_point,
            second_action,
        };
        self.analog.keys.insert(index.to_string(), new_key.clone());
        // The analog source releases any key this edit orphans, so the engine
        // emits nothing.
        if let Some(link) = &self.analog_link {
            link.input.send(InputMessage::Actuation(ActuationUpdate {
                index: index as usize,
                settings: new_key,
            }));
        }
        (Response::Ack, vec![])
    }

    fn discard_changes(&mut self) -> (Response, Vec<DeviceCommand>) {
        let saved = self.saved.clone();
        self.configured_default = saved.default_profile;
        self.auto_switch = saved.auto_switch;
        self.tray = saved.tray;
        self.input_mode = saved.input_mode;
        self.analog = saved.analog;
        self.profiles = saved.profiles;
        self.macros = saved.macros;

        self.send_actuation_points();

        if !self.profiles.contains_key(&self.active_profile) {
            self.active_profile = self.configured_default.clone();
        }
        // The keypad may still show a discarded colour.
        (Response::Ack, vec![self.active_lighting_command()])
    }

    fn create_profile(&mut self, name: String) -> (Response, Vec<DeviceCommand>) {
        if name.is_empty() {
            return (
                error_response("profile name must not be empty".into()),
                vec![],
            );
        }
        if self.profiles.contains_key(&name) {
            return (
                error_response(format!("profile already exists: {name}")),
                vec![],
            );
        }
        self.profiles.insert(name.clone(), Profile::new(name));
        (Response::Ack, vec![])
    }

    fn duplicate_profile(
        &mut self,
        source_name: String,
        new_name: String,
    ) -> (Response, Vec<DeviceCommand>) {
        if new_name.is_empty() {
            return (
                error_response("profile name must not be empty".into()),
                vec![],
            );
        }
        let Some(source_profile) = self.profiles.get(&source_name) else {
            return (
                error_response(format!("no such profile: {source_name}")),
                vec![],
            );
        };
        if self.profiles.contains_key(&new_name) {
            return (
                error_response(format!("profile already exists: {new_name}")),
                vec![],
            );
        }

        let mut copy = source_profile.clone();
        copy.name = new_name.clone();
        // Two profiles linked to one app would make auto-switch ambiguous.
        copy.linked_app = None;
        self.profiles.insert(new_name, copy);
        (Response::Ack, vec![])
    }

    fn export_profile(&self, name: String) -> (Response, Vec<DeviceCommand>) {
        let Some(profile) = self.profiles.get(&name) else {
            return (error_response(format!("no such profile: {name}")), vec![]);
        };
        let macros = tartarust_ipc::referenced_macro_names(profile)
            .iter()
            .filter_map(|macro_name| {
                self.macros
                    .get(macro_name)
                    .cloned()
                    .map(|mut bundled_macro| {
                        bundled_macro.name = macro_name.clone();
                        bundled_macro
                    })
            })
            .collect();

        let mut profile = profile.clone();
        profile.name = name;
        (
            Response::ProfileExport(tartarust_ipc::ProfileExport::new(profile, macros)),
            vec![],
        )
    }

    /// Every rejection happens before any state changes.
    fn import_profile(
        &mut self,
        mut profile: Profile,
        macros: Vec<Macro>,
        rename: Option<String>,
        overwrite: bool,
    ) -> (Response, Vec<DeviceCommand>) {
        let target = rename.unwrap_or_else(|| profile.name.clone());
        if target.is_empty() {
            return (
                error_response("imported profile has an empty name".into()),
                vec![],
            );
        }

        // Rejected even with `overwrite`, which would silently keep only the last one.
        {
            let mut seen: BTreeMap<&str, &Macro> = BTreeMap::new();
            for bundled_macro in &macros {
                if let Some(previous) = seen.insert(bundled_macro.name.as_str(), bundled_macro)
                    && *previous != *bundled_macro
                {
                    return (
                        error_response(format!(
                            "bundle contains two macros named {} with different steps",
                            bundled_macro.name
                        )),
                        vec![],
                    );
                }
            }
        }
        for bundled_macro in &macros {
            if let Err(message) = validate_macro(bundled_macro) {
                return (error_response(message), vec![]);
            }
        }

        if !overwrite {
            if self.profiles.contains_key(&target) {
                return (
                    error_response(format!(
                        "profile already exists: {target} (rename the import, or re-import with \
                         overwrite — which also replaces any conflicting bundled macros)"
                    )),
                    vec![],
                );
            }
            if let Some(conflict) = macros.iter().find(|bundled_macro| {
                self.macros
                    .get(&bundled_macro.name)
                    .is_some_and(|existing| *existing != **bundled_macro)
            }) {
                return (
                    error_response(format!(
                        "macro already exists with different steps: {} (re-import with overwrite)",
                        conflict.name
                    )),
                    vec![],
                );
            }
        }

        // evdev has aliases, so two spellings in one bundle can name the same key
        // and one action would be silently dropped.
        for layer in [Layer::Base, Layer::Hypershift] {
            let mut canonical_binds = BTreeMap::new();
            let mut spellings: BTreeMap<String, String> = BTreeMap::new();
            for (bundled_key_name, action) in std::mem::take(profile.layer_mut(layer)) {
                let Some(code) = parse_key(&bundled_key_name) else {
                    return (
                        error_response(format!("unknown key name in bundle: {bundled_key_name}")),
                        vec![],
                    );
                };
                let name = key_name(code);
                if let Some(first_spelling) =
                    spellings.insert(name.clone(), bundled_key_name.clone())
                {
                    return (
                        error_response(format!(
                            "bundle binds {first_spelling} and {bundled_key_name}, which are aliases of the same \
                             physical key ({name})"
                        )),
                        vec![],
                    );
                }
                canonical_binds.insert(name, action);
            }
            *profile.layer_mut(layer) = canonical_binds;
        }

        for bundled_macro in macros {
            self.macros
                .insert(bundled_macro.name.clone(), bundled_macro);
        }
        if let Some(linked_app) = profile.linked_app.clone()
            && self.profiles.values().any(|other| {
                other.name != target && other.linked_app.as_deref() == Some(linked_app.as_str())
            })
        {
            profile.linked_app = None;
        }
        profile.name = target.clone();
        self.profiles.insert(target.clone(), profile);
        if self.active_profile == target {
            // `activate_profile` would no-op on the already active name.
            return (Response::Ack, vec![self.active_lighting_command()]);
        }
        (Response::Ack, vec![])
    }

    fn rename_profile(
        &mut self,
        current_name: String,
        new_name: String,
    ) -> (Response, Vec<DeviceCommand>) {
        if new_name.is_empty() {
            return (
                error_response("profile name must not be empty".into()),
                vec![],
            );
        }
        if !self.profiles.contains_key(&current_name) {
            return (
                error_response(format!("no such profile: {current_name}")),
                vec![],
            );
        }
        if self.profiles.contains_key(&new_name) {
            return (
                error_response(format!("profile already exists: {new_name}")),
                vec![],
            );
        }

        let mut profile = self.profiles.remove(&current_name).expect("checked above");
        profile.name = new_name.clone();
        self.profiles.insert(new_name.clone(), profile);
        if self.active_profile == current_name {
            self.active_profile = new_name.clone();
        }
        if self.configured_default == current_name {
            self.configured_default = new_name;
        }
        (Response::Ack, vec![])
    }

    fn delete_profile(&mut self, name: String) -> (Response, Vec<DeviceCommand>) {
        if !self.profiles.contains_key(&name) {
            return (error_response(format!("no such profile: {name}")), vec![]);
        }
        if self.active_profile == name {
            return (
                error_response("cannot delete the active profile".into()),
                vec![],
            );
        }
        if self.configured_default == name {
            return (
                error_response("cannot delete the startup (default) profile".into()),
                vec![],
            );
        }
        if self.profiles.len() == 1 {
            return (
                error_response("cannot delete the last profile".into()),
                vec![],
            );
        }
        self.profiles.remove(&name);
        (Response::Ack, vec![])
    }

    fn switch_profile(&mut self, name: String) -> (Response, Vec<DeviceCommand>) {
        if !self.profiles.contains_key(&name) {
            return (error_response(format!("no such profile: {name}")), vec![]);
        }
        let device_commands = self.activate_profile(&name);
        (Response::Ack, device_commands)
    }

    fn set_profile_linked_app(
        &mut self,
        name: String,
        linked_app: Option<String>,
    ) -> (Response, Vec<DeviceCommand>) {
        let Some(profile) = self.profiles.get_mut(&name) else {
            return (error_response(format!("no such profile: {name}")), vec![]);
        };
        profile.linked_app = linked_app;
        (Response::Ack, vec![])
    }

    fn set_default_profile(&mut self, name: String) -> (Response, Vec<DeviceCommand>) {
        if !self.profiles.contains_key(&name) {
            return (error_response(format!("no such profile: {name}")), vec![]);
        }
        self.configured_default = name;
        (Response::Ack, vec![])
    }

    fn set_thumb_axis_mode(
        &mut self,
        profile_name: String,
        mode: ThumbAxisMode,
    ) -> (Response, Vec<DeviceCommand>) {
        let Some(profile) = self.profiles.get_mut(&profile_name) else {
            return (
                error_response(format!("no such profile: {profile_name}")),
                vec![],
            );
        };
        profile.thumb_axis_mode = mode;
        (Response::Ack, vec![])
    }

    fn set_bind(
        &mut self,
        profile_name: String,
        layer: Layer,
        requested_key_name: String,
        action: Option<BindAction>,
    ) -> (Response, Vec<DeviceCommand>) {
        let Some(code) = parse_key(&requested_key_name) else {
            return (
                error_response(format!("unknown key name: {requested_key_name}")),
                vec![],
            );
        };
        // Stored under the spelling `resolve` looks up, so that an alias still matches.
        let canonical_name = key_name(code);
        let Some(profile) = self.profiles.get_mut(&profile_name) else {
            return (
                error_response(format!("no such profile: {profile_name}")),
                vec![],
            );
        };
        match action {
            Some(action) => {
                profile.layer_mut(layer).insert(canonical_name, action);
            }
            None => {
                profile.layer_mut(layer).remove(&canonical_name);
            }
        }
        (Response::Ack, vec![])
    }

    fn get_lighting(&self, profile_name: Option<String>) -> (Response, Vec<DeviceCommand>) {
        let name = profile_name.as_deref().unwrap_or(&self.active_profile);
        match self.profiles.get(name) {
            Some(profile) => (Response::Lighting(profile.lighting.clone()), vec![]),
            None => (error_response(format!("no such profile: {name}")), vec![]),
        }
    }

    fn set_lighting(
        &mut self,
        profile_name: Option<String>,
        lighting: LightingState,
    ) -> (Response, Vec<DeviceCommand>) {
        let name = profile_name.unwrap_or_else(|| self.active_profile.clone());
        let Some(profile) = self.profiles.get_mut(&name) else {
            return (error_response(format!("no such profile: {name}")), vec![]);
        };
        let previous = std::mem::replace(&mut profile.lighting, lighting.clone());

        let device_commands = if name != self.active_profile {
            vec![]
        } else if previous == lighting {
            // Choosing the same colour again is how a user repairs a keypad that shows another.
            vec![DeviceCommand::ApplyLighting(lighting)]
        } else {
            vec![DeviceCommand::UpdateLighting(lighting)]
        };
        (Response::Ack, device_commands)
    }

    fn set_brightness(&mut self, level: u8) -> (Response, Vec<DeviceCommand>) {
        let mut lighting = self
            .profiles
            .get(&self.active_profile)
            .map(|profile| profile.lighting.clone())
            .unwrap_or_default();
        lighting.brightness = level;
        self.set_lighting(None, lighting)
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

/// Playback drops unknown steps, so a mistyped `Release` would leave its key stuck
/// on the virtual device.
fn validate_macro(definition: &Macro) -> Result<(), String> {
    if definition.name.is_empty() {
        return Err("macro name must not be empty".into());
    }
    definition.validate()?;
    for step in &definition.steps {
        if let MacroStep::Press {
            key_name: step_key_name,
        }
        | MacroStep::Release {
            key_name: step_key_name,
        } = step
            && parse_key(step_key_name).is_none()
        {
            return Err(format!("unknown key name in macro step: {step_key_name}"));
        }
    }
    Ok(())
}

fn error_response(message: String) -> Response {
    Response::Error { message }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_thread::input_channel;
    use evdev::EventType;
    use std::collections::BTreeMap;
    use tartarust_ipc::model::{Effect, LightingState, MacroStep, Rgb};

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
        let (response, _) = engine.apply(Request::SwitchProfile { name: "p2".into() }, "test");
        assert_eq!(response, Response::Ack);
        assert_eq!(engine.active_profile(), "p2");
        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 0)),
            vec![(KeyCode::KEY_1.0, 0)]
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
        engine.apply(
            Request::CreateProfile {
                name: "other".into(),
            },
            "t",
        );
        let start = Instant::now();
        engine.handle_key(KeyCode::KEY_UP, 1, start);
        assert_eq!(engine.active_profile(), "default");

        let deadline = engine.next_deadline().unwrap();
        assert_eq!(engine.run_due(deadline).commands.len(), 1);
        assert_eq!(engine.active_profile(), "other");
        assert_eq!(engine.next_deadline(), None);
    }

    #[test]
    fn set_thumb_axis_mode_persists_and_is_live() {
        let mut engine = thumb_engine(ThumbAxisMode::Eight, vec![]);
        assert_eq!(
            engine.active_profile_thumb_axis_mode(),
            ThumbAxisMode::Eight
        );
        let (response, _) = engine.apply(
            Request::SetThumbAxisMode {
                profile: "default".into(),
                mode: ThumbAxisMode::Four,
            },
            "t",
        );
        assert_eq!(response, Response::Ack);
        assert_eq!(engine.active_profile_thumb_axis_mode(), ThumbAxisMode::Four);
        assert_eq!(
            engine.config_snapshot().profiles["default"].thumb_axis_mode,
            ThumbAxisMode::Four
        );
    }

    #[test]
    fn set_profile_linked_app_sets_and_clears() {
        let mut engine = single_profile_engine();
        engine.apply(Request::CreateProfile { name: "fps".into() }, "t");
        let (response, _) = engine.apply(
            Request::SetProfileLinkedApp {
                name: "fps".into(),
                linked_app: Some("game".into()),
            },
            "t",
        );
        assert_eq!(response, Response::Ack);
        assert_eq!(engine.profile_for_app("game"), Some("fps".to_string()));
        let (unlink_response, _) = engine.apply(
            Request::SetProfileLinkedApp {
                name: "fps".into(),
                linked_app: None,
            },
            "t",
        );
        assert_eq!(unlink_response, Response::Ack);
        assert_eq!(engine.profile_for_app("game"), None);
        assert!(matches!(
            engine
                .apply(
                    Request::SetProfileLinkedApp {
                        name: "ghost".into(),
                        linked_app: None,
                    },
                    "t",
                )
                .0,
            Response::Error { .. }
        ));
    }

    #[test]
    fn set_default_profile_validates_and_persists() {
        let mut engine = single_profile_engine();
        engine.apply(Request::CreateProfile { name: "fps".into() }, "t");
        let (response, _) = engine.apply(Request::SetDefaultProfile { name: "fps".into() }, "t");
        assert_eq!(response, Response::Ack);
        assert_eq!(
            engine.active_profile(),
            "default",
            "default change must not switch live"
        );
        assert_eq!(engine.config_snapshot().default_profile, "fps");
        assert!(matches!(
            engine
                .apply(
                    Request::SetDefaultProfile {
                        name: "ghost".into()
                    },
                    "t"
                )
                .0,
            Response::Error { .. }
        ));
    }

    fn single_profile_engine() -> Engine {
        Engine::new(config_with("default", vec![Profile::new("default")]))
    }

    #[test]
    fn create_rename_delete_profile() {
        let mut engine = single_profile_engine();
        assert_eq!(
            engine
                .apply(Request::CreateProfile { name: "fps".into() }, "t")
                .0,
            Response::Ack
        );
        assert!(matches!(
            engine
                .apply(Request::CreateProfile { name: "fps".into() }, "t")
                .0,
            Response::Error { .. }
        ));
        assert_eq!(
            engine
                .apply(
                    Request::RenameProfile {
                        current_name: "fps".into(),
                        new_name: "shooter".into()
                    },
                    "t"
                )
                .0,
            Response::Ack
        );
        assert_eq!(
            engine
                .apply(
                    Request::DeleteProfile {
                        name: "shooter".into()
                    },
                    "t"
                )
                .0,
            Response::Ack
        );
        assert!(matches!(
            engine
                .apply(
                    Request::DeleteProfile {
                        name: "default".into()
                    },
                    "t"
                )
                .0,
            Response::Error { .. }
        ));
    }

    #[test]
    fn create_rename_duplicate_reject_empty_profile_names() {
        let mut engine = single_profile_engine();
        assert!(matches!(
            engine
                .apply(Request::CreateProfile { name: "".into() }, "t")
                .0,
            Response::Error { .. }
        ));
        assert!(matches!(
            engine
                .apply(
                    Request::DuplicateProfile {
                        source_name: "default".into(),
                        new_name: "".into()
                    },
                    "t"
                )
                .0,
            Response::Error { .. }
        ));
        assert!(matches!(
            engine
                .apply(
                    Request::RenameProfile {
                        current_name: "default".into(),
                        new_name: "".into()
                    },
                    "t"
                )
                .0,
            Response::Error { .. }
        ));
        assert!(
            engine
                .config_snapshot()
                .profiles
                .keys()
                .all(|name| !name.is_empty())
        );
        assert_eq!(engine.active_profile(), "default");
    }

    #[test]
    fn set_bind_validates_and_mutates() {
        let mut engine = single_profile_engine();
        let set_reply = engine.apply(
            Request::SetBind {
                profile: "default".into(),
                layer: Layer::Base,
                key_name: "KEY_A".into(),
                action: Some(key_action(&["KEY_F1"])),
            },
            "t",
        );
        assert_eq!(set_reply.0, Response::Ack);
        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 1)),
            vec![(KeyCode::KEY_F1.0, 1)]
        );
        assert!(matches!(
            engine
                .apply(
                    Request::SetBind {
                        profile: "default".into(),
                        layer: Layer::Base,
                        key_name: "KEY_NOPE".into(),
                        action: None,
                    },
                    "t",
                )
                .0,
            Response::Error { .. }
        ));
    }

    #[test]
    fn set_bind_stores_canonical_key_name() {
        let mut engine = single_profile_engine();
        let requested_name = "KEY_A".to_string();
        let canonical_name = key_name(KeyCode::KEY_A);
        engine.apply(
            Request::SetBind {
                profile: "default".into(),
                layer: Layer::Base,
                key_name: requested_name,
                action: Some(key_action(&["KEY_F1"])),
            },
            "t",
        );
        let profile = engine.profiles.get("default").unwrap();
        assert!(
            profile.base.contains_key(&canonical_name),
            "bind must be stored under the canonical key name `{canonical_name}`"
        );
        assert_eq!(
            emitted_keys(&engine.key(KeyCode::KEY_A, 1)),
            vec![(KeyCode::KEY_F1.0, 1)]
        );
    }

    #[test]
    fn set_lighting_active_emits_device_command_inactive_does_not() {
        let mut engine = single_profile_engine();
        engine.apply(
            Request::CreateProfile {
                name: "other".into(),
            },
            "t",
        );
        let lighting = LightingState {
            effect: Effect::None,
            brightness: 200,
        };

        let (response, commands) = engine.apply(
            Request::SetLighting {
                profile: Some("default".into()),
                lighting: lighting.clone(),
            },
            "t",
        );
        assert_eq!(response, Response::Ack);
        assert_eq!(
            commands,
            vec![DeviceCommand::UpdateLighting(lighting.clone())]
        );

        let (_, commands) = engine.apply(
            Request::SetLighting {
                profile: Some("default".into()),
                lighting: lighting.clone(),
            },
            "t",
        );
        assert_eq!(
            commands,
            vec![DeviceCommand::ApplyLighting(lighting.clone())],
            "choosing the same lighting again writes all of it"
        );

        let (inactive_response, inactive_commands) = engine.apply(
            Request::SetLighting {
                profile: Some("other".into()),
                lighting,
            },
            "t",
        );
        assert_eq!(inactive_response, Response::Ack);
        assert!(inactive_commands.is_empty());
    }

    #[test]
    fn set_brightness_emits_device_command_and_stores() {
        let mut engine = single_profile_engine();
        let (response, commands) = engine.apply(Request::SetBrightness { level: 42 }, "t");
        assert_eq!(response, Response::Ack);
        assert_eq!(
            commands,
            vec![DeviceCommand::UpdateLighting(LightingState {
                brightness: 42,
                ..LightingState::default()
            })]
        );

        if let (Response::Lighting(lighting), _) =
            engine.apply(Request::GetLighting { profile: None }, "t")
        {
            assert_eq!(lighting.brightness, 42);
        } else {
            panic!("expected lighting");
        }
    }

    #[test]
    fn macro_save_get_list_delete() {
        let mut engine = single_profile_engine();
        let saved_macro = Macro {
            name: "m".into(),
            steps: vec![MacroStep::Press {
                key_name: "KEY_A".into(),
            }],
        };

        assert_eq!(
            engine
                .apply(
                    Request::SaveMacro {
                        r#macro: saved_macro.clone()
                    },
                    "t"
                )
                .0,
            Response::Ack
        );
        if let (Response::Macros { names }, _) = engine.apply(Request::ListMacros, "t") {
            assert_eq!(names, vec!["m".to_string()]);
        } else {
            panic!("expected macros list");
        }

        assert_eq!(
            engine.apply(Request::GetMacro { name: "m".into() }, "t").0,
            Response::Macro(saved_macro)
        );
        assert!(matches!(
            engine
                .apply(
                    Request::GetMacro {
                        name: "nope".into()
                    },
                    "t"
                )
                .0,
            Response::Error { .. }
        ));

        assert_eq!(
            engine
                .apply(Request::DeleteMacro { name: "m".into() }, "t")
                .0,
            Response::Ack
        );
        assert!(matches!(
            engine
                .apply(Request::DeleteMacro { name: "m".into() }, "t")
                .0,
            Response::Error { .. }
        ));
    }

    #[test]
    fn save_macro_rejects_bad_step_keys_and_empty_names() {
        let mut engine = single_profile_engine();
        let (response, _) = engine.apply(
            Request::SaveMacro {
                r#macro: Macro {
                    name: "burst".into(),
                    steps: vec![MacroStep::Press {
                        key_name: "KEY_TPYO".into(),
                    }],
                },
            },
            "t",
        );
        let Response::Error { message } = response else {
            panic!("a typo'd step key must reject the macro");
        };
        assert!(message.contains("KEY_TPYO"));
        assert!(
            !engine.macros.contains_key("burst"),
            "nothing must be stored"
        );

        // TOML integers are i64, so an over-cap delay could never be saved.
        assert!(matches!(
            engine
                .apply(
                    Request::SaveMacro {
                        r#macro: Macro {
                            name: "stall".into(),
                            steps: vec![MacroStep::Delay {
                                milliseconds: tartarust_ipc::model::MAX_MACRO_DELAY_MS + 1,
                            }],
                        },
                    },
                    "t",
                )
                .0,
            Response::Error { .. }
        ));
        assert!(
            !engine.macros.contains_key("stall"),
            "nothing must be stored"
        );

        assert!(matches!(
            engine
                .apply(
                    Request::SaveMacro {
                        r#macro: Macro {
                            name: String::new(),
                            steps: vec![],
                        },
                    },
                    "t",
                )
                .0,
            Response::Error { .. }
        ));

        assert_eq!(
            engine
                .apply(
                    Request::SaveMacro {
                        r#macro: Macro {
                            name: "ok".into(),
                            steps: vec![
                                MacroStep::Delay { milliseconds: 5 },
                                MacroStep::Press {
                                    key_name: "KEY_A".into(),
                                },
                                MacroStep::Release {
                                    key_name: "KEY_A".into(),
                                },
                            ],
                        },
                    },
                    "t",
                )
                .0,
            Response::Ack
        );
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
        engine.apply(Request::SwitchProfile { name: "fps".into() }, "t");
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
    fn set_auto_switch_toggles_and_persists_in_snapshot() {
        let mut engine = auto_switch_engine(true);
        assert!(engine.auto_switch_enabled());
        let (response, _) = engine.apply(Request::SetAutoSwitch { enabled: false }, "t");
        assert_eq!(response, Response::Ack);
        assert!(!engine.auto_switch_enabled());
        assert!(!engine.config_snapshot().auto_switch);
        assert!(engine.on_focused_app("game").is_empty());
    }

    #[test]
    fn snapshot_keeps_configured_default_not_active() {
        let mut engine = auto_switch_engine(true);
        engine.on_focused_app("game");
        assert_eq!(engine.active_profile(), "fps");
        assert_eq!(
            engine.config_snapshot().default_profile,
            "default",
            "auto-switch must not change the persisted startup profile"
        );
    }

    #[test]
    fn snapshot_preserves_input_mode_and_analog_through_mutation() {
        let mut analog = AnalogConfig {
            keys: BTreeMap::new(),
        };
        analog.keys.insert(
            "5".to_string(),
            crate::state::AnalogKey {
                key_name: "KEY_Q".into(),
                actuation_point: 0x60,
                release_point: 0x50,
                second_actuation_point: Some(0xC0),
                second_action: Some("KEY_LEFTSHIFT".into()),
            },
        );
        let mut config = config_with("default", vec![Profile::new("default")]);
        config.input_mode = InputMode::Analog;
        config.analog = analog.clone();
        let mut engine = Engine::new(config);

        let (response, _) = engine.apply(
            Request::SetBind {
                profile: "default".into(),
                layer: Layer::Base,
                key_name: "KEY_A".into(),
                action: Some(key_action(&["KEY_F1"])),
            },
            "t",
        );
        assert_eq!(response, Response::Ack);

        let snapshot = engine.config_snapshot();
        assert_eq!(snapshot.input_mode, InputMode::Analog);
        assert_eq!(
            snapshot.analog, analog,
            "analog map must survive a mutating edit"
        );
    }

    fn analog_engine() -> Engine {
        let mut analog = AnalogConfig {
            keys: BTreeMap::new(),
        };
        analog.keys.insert(
            "5".to_string(),
            AnalogKey {
                key_name: "KEY_Q".into(),
                actuation_point: 0x60,
                release_point: 0x50,
                second_actuation_point: None,
                second_action: None,
            },
        );
        let mut config = config_with("default", vec![Profile::new("default")]);
        config.input_mode = InputMode::Analog;
        config.analog = analog;
        Engine::new(config)
    }

    #[test]
    fn set_actuation_updates_config_and_persists() {
        let mut engine = analog_engine();
        let (response, commands) = engine.apply(
            Request::SetActuation {
                index: 5,
                actuation_point: 0x40,
                release_point: 0x30,
                second_actuation_point: Some(0xC0),
                second_action: Some("KEY_LEFTSHIFT".into()),
            },
            "t",
        );
        assert_eq!(response, Response::Ack);
        assert!(commands.is_empty());
        let analog_key = &engine.config_snapshot().analog.keys["5"];
        assert_eq!(analog_key.actuation_point, 0x40);
        assert_eq!(analog_key.release_point, 0x30);
        assert_eq!(analog_key.second_actuation_point, Some(0xC0));
        assert_eq!(analog_key.second_action.as_deref(), Some("KEY_LEFTSHIFT"));
        assert_eq!(analog_key.key_name, "KEY_Q");
    }

    #[test]
    fn set_actuation_rejects_unconfigured_index() {
        let mut engine = analog_engine();
        assert!(matches!(
            engine
                .apply(
                    Request::SetActuation {
                        index: 6,
                        actuation_point: 0x60,
                        release_point: 0x50,
                        second_actuation_point: None,
                        second_action: None,
                    },
                    "t",
                )
                .0,
            Response::Error { .. }
        ));
    }

    #[test]
    fn set_actuation_rejects_out_of_range_index_and_bad_second() {
        let mut engine = analog_engine();
        assert!(matches!(
            engine
                .apply(
                    Request::SetActuation {
                        index: 99,
                        actuation_point: 0x60,
                        release_point: 0x50,
                        second_actuation_point: None,
                        second_action: None,
                    },
                    "t",
                )
                .0,
            Response::Error { .. }
        ));
        assert!(matches!(
            engine
                .apply(
                    Request::SetActuation {
                        index: 5,
                        actuation_point: 0x60,
                        release_point: 0x50,
                        second_actuation_point: Some(0xC0),
                        second_action: None,
                    },
                    "t",
                )
                .0,
            Response::Error { .. }
        ));
        assert!(matches!(
            engine
                .apply(
                    Request::SetActuation {
                        index: 5,
                        actuation_point: 0x60,
                        release_point: 0x50,
                        second_actuation_point: Some(0xC0),
                        second_action: Some("KEY_NOPE".into()),
                    },
                    "t",
                )
                .0,
            Response::Error { .. }
        ));
    }

    #[test]
    fn get_analog_state_without_source_is_inactive_with_config() {
        let mut engine = analog_engine();
        let (response, _) = engine.apply(Request::GetAnalogState, "t");
        let tartarust_ipc::Response::AnalogState(state) = response else {
            panic!("expected AnalogState");
        };
        assert!(!state.analog_active);
        assert!(state.pressures.is_empty());
        assert_eq!(state.keys.len(), 1);
        assert_eq!(state.keys[0].index, 5);
        assert_eq!(state.keys[0].key_name, "KEY_Q");
    }

    #[test]
    fn get_analog_state_skips_out_of_range_indices() {
        let mut analog = AnalogConfig {
            keys: BTreeMap::new(),
        };
        for (index, key_name) in [("5", "KEY_Q"), ("99", "KEY_X")] {
            analog.keys.insert(
                index.to_string(),
                AnalogKey {
                    key_name: key_name.into(),
                    actuation_point: 0x60,
                    release_point: 0x50,
                    second_actuation_point: None,
                    second_action: None,
                },
            );
        }
        let mut config = config_with("default", vec![Profile::new("default")]);
        config.input_mode = InputMode::Analog;
        config.analog = analog;
        let mut engine = Engine::new(config);

        let (response, _) = engine.apply(Request::GetAnalogState, "t");
        let Response::AnalogState(state) = response else {
            panic!("expected AnalogState");
        };
        assert_eq!(
            state.keys.len(),
            1,
            "index 99 is out of range and must be dropped"
        );
        assert_eq!(state.keys[0].index, 5);
    }

    #[test]
    fn get_analog_state_with_active_snapshot_reports_pressures() {
        use crate::analog_source::AnalogSnapshot;
        let mut engine = analog_engine();
        let snapshot = AnalogSnapshot::new();
        let (input, _input_receiver) = input_channel().unwrap();
        let link = AnalogLink {
            snapshot: snapshot.clone(),
            input,
        };
        engine.attach(engine.device_info.clone(), Some(link));

        let (response, _) = engine.apply(Request::GetAnalogState, "t");
        if let tartarust_ipc::Response::AnalogState(state) = response {
            assert!(!state.analog_active);
            assert!(state.pressures.is_empty());
        } else {
            panic!("expected AnalogState");
        }

        snapshot.mark_active_for_test();
        snapshot.store_frame_for_test(5, 0x7F);

        let (response, _) = engine.apply(Request::GetAnalogState, "t");
        let tartarust_ipc::Response::AnalogState(state) = response else {
            panic!("expected AnalogState");
        };
        assert!(state.analog_active);
        assert_eq!(state.pressures.len(), tartarust_protocol::ANALOG_KEY_COUNT);
        assert_eq!(state.pressures[5], 0x7F);
    }

    #[test]
    fn set_actuation_pushes_to_live_actuator_channel() {
        use crate::analog_source::AnalogSnapshot;
        let mut engine = analog_engine();
        let snapshot = AnalogSnapshot::new();
        let (input, input_receiver) = input_channel().unwrap();
        engine.attach(
            engine.device_info.clone(),
            Some(AnalogLink { snapshot, input }),
        );
        let Ok(InputMessage::Actuation(update)) = input_receiver.messages.try_recv() else {
            panic!("a new link gets the actuation points");
        };
        assert_eq!(update.settings.actuation_point, 0x60);

        let (response, _) = engine.apply(
            Request::SetActuation {
                index: 5,
                actuation_point: 0x40,
                release_point: 0x30,
                second_actuation_point: None,
                second_action: None,
            },
            "t",
        );
        assert_eq!(response, Response::Ack);
        let Ok(InputMessage::Actuation(update)) = input_receiver.messages.try_recv() else {
            panic!("an update was sent");
        };
        assert_eq!(update.index, 5);
        assert_eq!(update.settings.actuation_point, 0x40);
        assert_eq!(update.settings.key_name, "KEY_Q");
    }

    #[test]
    fn discard_restores_saved_config_and_reactivates() {
        let mut engine = Engine::new(layered_config(vec![], vec![]));
        let before = engine.config_snapshot();

        let (response, _) = engine.apply(Request::SetBrightness { level: 7 }, "t");
        assert_eq!(response, Response::Ack);
        let (response, _) = engine.apply(
            Request::CreateProfile {
                name: "scratch".into(),
            },
            "t",
        );
        assert_eq!(response, Response::Ack);
        let (response, _) = engine.apply(
            Request::SwitchProfile {
                name: "scratch".into(),
            },
            "t",
        );
        assert_eq!(response, Response::Ack);
        assert!(engine.is_dirty(), "session edits must read as unsaved");

        let (response, commands) = engine.apply(Request::DiscardChanges, "t");
        assert_eq!(response, Response::Ack);
        assert_eq!(commands, vec![engine.active_lighting_command()]);
        assert!(!engine.is_dirty(), "a discarded session must read clean");
        assert_eq!(
            engine.config_snapshot(),
            before,
            "discard must restore the exact last-saved config"
        );
        let (response, _) = engine.apply(Request::GetStatus, "t");
        let Response::Status(status) = response else {
            panic!("expected Status");
        };
        assert_eq!(status.active_profile, status.default_profile);
    }

    #[test]
    fn discard_restores_the_light_of_an_unchanged_profile() {
        let mut engine = single_profile_engine();
        let saved_lighting = engine.active_lighting_command();
        engine.apply(Request::SetBrightness { level: 7 }, "t");

        let (_, commands) = engine.apply(Request::DiscardChanges, "t");
        assert_eq!(commands, vec![saved_lighting]);
    }

    #[test]
    fn lost_input_releases_keys_and_reads_as_disconnected() {
        let mut engine = single_profile_engine();
        let device_info = DeviceInfo {
            firmware: Some("v1.02".into()),
            serial: None,
            connected: true,
        };
        engine.attach(device_info, None);
        engine.key(KeyCode::KEY_X, 1);

        let released = engine.detach();
        assert_eq!(frame_keys(&released), vec![(KeyCode::KEY_X.0, 0)]);
        let (Response::Status(status), _) = engine.apply(Request::GetStatus, "t") else {
            panic!("expected status");
        };
        assert!(!status.device_connected);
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
    fn unsaved_is_a_saved_config_diff_and_manual_revert_clears_it() {
        let mut engine = Engine::new(layered_config(vec![], vec![]));
        let bind = |action: Option<BindAction>| Request::SetBind {
            profile: "default".into(),
            layer: Layer::Base,
            key_name: "KEY_A".into(),
            action,
        };

        assert!(!engine.is_dirty());
        let (Response::Status(status), _) = engine.apply(Request::GetStatus, "v") else {
            panic!("expected status");
        };
        assert!(!status.unsaved_changes);

        engine.apply(bind(Some(BindAction::Disable)), "v");
        assert!(engine.is_dirty());
        let (Response::Status(status), _) = engine.apply(Request::GetStatus, "v") else {
            panic!("expected status");
        };
        assert!(status.unsaved_changes, "status must surface pending edits");

        engine.apply(bind(None), "v");
        assert!(
            !engine.is_dirty(),
            "a reverted edit must not read as unsaved"
        );

        engine.apply(bind(Some(BindAction::Disable)), "v");
        let (response, commands) = engine.apply(Request::SaveProfile { name: None }, "v");
        assert_eq!(response, Response::Ack);
        assert!(commands.is_empty());
        assert!(engine.is_dirty());

        let written = engine.config_snapshot();
        engine.apply(bind(None), "v");
        engine.mark_saved(written.clone());
        assert!(
            engine.is_dirty(),
            "an edit made while a save runs is not saved"
        );

        engine.apply(bind(Some(BindAction::Disable)), "v");
        assert!(!engine.is_dirty());
        assert_eq!(engine.config_snapshot(), written);
    }

    #[test]
    fn duplicate_profile_deep_copies_but_not_the_app_link() {
        let mut config = layered_config(vec![("KEY_A", BindAction::Disable)], vec![]);
        let profile = config.profiles.get_mut("default").unwrap();
        profile.linked_app = Some("game.exe".into());
        profile.thumb_axis_mode = ThumbAxisMode::Four;
        let mut engine = Engine::new(config);

        let (response, commands) = engine.apply(
            Request::DuplicateProfile {
                source_name: "default".into(),
                new_name: "copy".into(),
            },
            "v",
        );
        assert_eq!(response, Response::Ack);
        assert!(commands.is_empty());

        let (Response::Profile(copy), _) = engine.apply(
            Request::GetProfile {
                name: "copy".into(),
            },
            "v",
        ) else {
            panic!("expected the copied profile");
        };
        assert_eq!(copy.name, "copy");
        assert_eq!(copy.base.get("KEY_A"), Some(&BindAction::Disable));
        assert_eq!(copy.thumb_axis_mode, ThumbAxisMode::Four);
        assert_eq!(copy.linked_app, None, "app link must not be copied");

        let (Response::Profile(source_profile), _) = engine.apply(
            Request::GetProfile {
                name: "default".into(),
            },
            "v",
        ) else {
            panic!("expected the source profile");
        };
        assert_eq!(source_profile.linked_app.as_deref(), Some("game.exe"));

        assert!(matches!(
            engine
                .apply(
                    Request::DuplicateProfile {
                        source_name: "ghost".into(),
                        new_name: "x".into()
                    },
                    "v"
                )
                .0,
            Response::Error { .. }
        ));
        assert!(matches!(
            engine
                .apply(
                    Request::DuplicateProfile {
                        source_name: "default".into(),
                        new_name: "copy".into()
                    },
                    "v"
                )
                .0,
            Response::Error { .. }
        ));
    }

    #[test]
    fn export_bundles_the_profile_with_only_its_referenced_macros() {
        let mut config = layered_config(
            vec![(
                "KEY_A",
                BindAction::Macro {
                    name: "used".into(),
                },
            )],
            vec![(
                "KEY_B",
                BindAction::Macro {
                    name: "ghost".into(),
                },
            )],
        );
        config.macros.insert(
            "used".into(),
            Macro {
                name: "used".into(),
                steps: vec![MacroStep::Delay { milliseconds: 5 }],
            },
        );
        config.macros.insert(
            "unused".into(),
            Macro {
                name: "unused".into(),
                steps: vec![],
            },
        );
        let mut engine = Engine::new(config);

        let (Response::ProfileExport(bundle), commands) = engine.apply(
            Request::ExportProfile {
                name: "default".into(),
            },
            "v",
        ) else {
            panic!("expected a profile bundle");
        };
        assert!(commands.is_empty());
        assert_eq!(bundle.format, tartarust_ipc::PROFILE_EXPORT_FORMAT);
        assert_eq!(bundle.version, tartarust_ipc::PROFILE_EXPORT_VERSION);
        assert_eq!(bundle.profile.name, "default");
        assert_eq!(
            bundle
                .macros
                .iter()
                .map(|bundled_macro| bundled_macro.name.as_str())
                .collect::<Vec<_>>(),
            vec!["used"]
        );

        assert!(matches!(
            engine
                .apply(
                    Request::ExportProfile {
                        name: "ghost".into()
                    },
                    "v"
                )
                .0,
            Response::Error { .. }
        ));
    }

    #[test]
    fn import_roundtrips_an_exported_bundle_into_another_engine() {
        let mut config = layered_config(
            vec![(
                "KEY_A",
                BindAction::Macro {
                    name: "burst".into(),
                },
            )],
            vec![],
        );
        config.macros.insert(
            "burst".into(),
            Macro {
                name: "burst".into(),
                steps: vec![MacroStep::Press {
                    key_name: "KEY_1".into(),
                }],
            },
        );
        let mut source_engine = Engine::new(config);
        let (Response::ProfileExport(bundle), _) = source_engine.apply(
            Request::ExportProfile {
                name: "default".into(),
            },
            "v",
        ) else {
            panic!("expected a profile bundle");
        };

        let mut target_engine = Engine::new(layered_config(vec![], vec![]));
        assert!(!target_engine.is_dirty());
        let (response, commands) = target_engine.apply(
            Request::ImportProfile {
                profile: bundle.profile.clone(),
                macros: bundle.macros.clone(),
                rename: Some("imported".into()),
                overwrite: false,
            },
            "v",
        );
        assert_eq!(response, Response::Ack);
        assert!(
            commands.is_empty(),
            "importing an inactive profile is device-quiet"
        );
        assert!(target_engine.is_dirty(), "an import is an unsaved edit");

        let (Response::Profile(imported), _) = target_engine.apply(
            Request::GetProfile {
                name: "imported".into(),
            },
            "v",
        ) else {
            panic!("expected the imported profile");
        };
        let mut expected = bundle.profile.clone();
        expected.name = "imported".into();
        assert_eq!(imported, expected);
        let (Response::Macro(imported_macro), _) = target_engine.apply(
            Request::GetMacro {
                name: "burst".into(),
            },
            "v",
        ) else {
            panic!("expected the imported macro");
        };
        assert_eq!(imported_macro, bundle.macros[0]);
    }

    #[test]
    fn import_rejects_collisions_atomically() {
        let mut config = layered_config(vec![], vec![]);
        config.macros.insert(
            "m".into(),
            Macro {
                name: "m".into(),
                steps: vec![MacroStep::Delay { milliseconds: 1 }],
            },
        );
        let mut engine = Engine::new(config);

        assert!(matches!(
            engine
                .apply(
                    Request::ImportProfile {
                        profile: Profile::new("default"),
                        macros: vec![],
                        rename: None,
                        overwrite: false,
                    },
                    "v"
                )
                .0,
            Response::Error { .. }
        ));

        let (response, _) = engine.apply(
            Request::ImportProfile {
                profile: Profile::new("fresh"),
                macros: vec![Macro {
                    name: "m".into(),
                    steps: vec![MacroStep::Delay { milliseconds: 99 }],
                }],
                rename: None,
                overwrite: false,
            },
            "v",
        );
        assert!(matches!(response, Response::Error { .. }));
        assert!(
            matches!(
                engine
                    .apply(
                        Request::GetProfile {
                            name: "fresh".into()
                        },
                        "v"
                    )
                    .0,
                Response::Error { .. }
            ),
            "rejected import must not insert the profile"
        );
        let (Response::Macro(original_macro), _) =
            engine.apply(Request::GetMacro { name: "m".into() }, "v")
        else {
            panic!("expected the original macro");
        };
        assert_eq!(
            original_macro.steps,
            vec![MacroStep::Delay { milliseconds: 1 }]
        );
        assert!(
            !engine.is_dirty(),
            "a rejected import must not dirty the config"
        );

        let (response, _) = engine.apply(
            Request::ImportProfile {
                profile: Profile::new("fresh"),
                macros: vec![Macro {
                    name: "m".into(),
                    steps: vec![MacroStep::Delay { milliseconds: 1 }],
                }],
                rename: None,
                overwrite: false,
            },
            "v",
        );
        assert_eq!(response, Response::Ack);
    }

    #[test]
    fn import_overwrite_replaces_and_relights_the_active_profile() {
        let mut engine = Engine::new(layered_config(vec![("KEY_A", BindAction::Disable)], vec![]));
        let mut incoming = Profile::new("default");
        incoming
            .base
            .insert("KEY_A".into(), key_action(&["KEY_F5"]));
        incoming.lighting = LightingState {
            effect: Effect::Static {
                color: Rgb::new(1, 2, 3),
            },
            brightness: 9,
        };

        let (response, commands) = engine.apply(
            Request::ImportProfile {
                profile: incoming,
                macros: vec![],
                rename: None,
                overwrite: true,
            },
            "v",
        );
        assert_eq!(response, Response::Ack);
        assert_eq!(
            commands,
            vec![DeviceCommand::ApplyLighting(LightingState {
                effect: Effect::Static {
                    color: Rgb::new(1, 2, 3),
                },
                brightness: 9,
            })],
            "overwriting the ACTIVE profile must re-apply its lighting"
        );

        let down = engine.key(KeyCode::KEY_A, 1);
        assert_eq!(emitted_keys(&down), vec![(KeyCode::KEY_F5.0, 1)]);
    }

    #[test]
    fn import_rejects_intra_bundle_macro_conflicts() {
        let mut engine = Engine::new(layered_config(vec![], vec![]));
        let twins = vec![
            Macro {
                name: "burst".into(),
                steps: vec![MacroStep::Delay { milliseconds: 1 }],
            },
            Macro {
                name: "burst".into(),
                steps: vec![MacroStep::Delay { milliseconds: 2 }],
            },
        ];
        for overwrite in [false, true] {
            let (response, _) = engine.apply(
                Request::ImportProfile {
                    profile: Profile::new("fresh"),
                    macros: twins.clone(),
                    rename: None,
                    overwrite,
                },
                "v",
            );
            assert!(matches!(response, Response::Error { .. }));
        }
        assert!(matches!(
            engine
                .apply(
                    Request::GetMacro {
                        name: "burst".into()
                    },
                    "v"
                )
                .0,
            Response::Error { .. }
        ));
        assert!(!engine.is_dirty());
    }

    #[test]
    fn import_clears_a_colliding_app_link_but_keeps_a_unique_one() {
        let mut config = layered_config(vec![], vec![]);
        config.profiles.get_mut("default").unwrap().linked_app = Some("game".into());
        let mut engine = Engine::new(config);

        let mut colliding = Profile::new("backup");
        colliding.linked_app = Some("game".into());
        assert_eq!(
            engine
                .apply(
                    Request::ImportProfile {
                        profile: colliding,
                        macros: vec![],
                        rename: None,
                        overwrite: false,
                    },
                    "v",
                )
                .0,
            Response::Ack
        );
        let (Response::Profile(imported), _) = engine.apply(
            Request::GetProfile {
                name: "backup".into(),
            },
            "v",
        ) else {
            panic!("expected the imported profile");
        };
        assert_eq!(
            imported.linked_app, None,
            "colliding app link must be cleared"
        );

        let mut unique = Profile::new("solo");
        unique.linked_app = Some("editor".into());
        engine.apply(
            Request::ImportProfile {
                profile: unique,
                macros: vec![],
                rename: None,
                overwrite: false,
            },
            "v",
        );
        let (Response::Profile(imported), _) = engine.apply(
            Request::GetProfile {
                name: "solo".into(),
            },
            "v",
        ) else {
            panic!("expected the imported profile");
        };
        assert_eq!(imported.linked_app.as_deref(), Some("editor"));
    }

    #[test]
    fn import_rejects_aliased_bind_keys() {
        // Both names are evdev code 372.
        let mut engine = Engine::new(layered_config(vec![], vec![]));
        let mut profile = Profile::new("fresh");
        profile
            .base
            .insert("KEY_ZOOM".into(), key_action(&["KEY_F1"]));
        profile
            .base
            .insert("KEY_FULL_SCREEN".into(), key_action(&["KEY_F2"]));

        let (response, _) = engine.apply(
            Request::ImportProfile {
                profile,
                macros: vec![],
                rename: None,
                overwrite: false,
            },
            "v",
        );
        let Response::Error { message } = response else {
            panic!("aliased bind keys must reject the import");
        };
        assert!(
            message.contains("KEY_ZOOM") && message.contains("KEY_FULL_SCREEN"),
            "the error must name both spellings: {message}"
        );
        assert!(matches!(
            engine
                .apply(
                    Request::GetProfile {
                        name: "fresh".into()
                    },
                    "v"
                )
                .0,
            Response::Error { .. }
        ));
    }

    #[test]
    fn export_normalizes_the_profile_name_to_its_map_key() {
        let mut config = layered_config(vec![], vec![]);
        config.profiles.get_mut("default").unwrap().name = "stale".into();
        let mut engine = Engine::new(config);
        let (Response::ProfileExport(bundle), _) = engine.apply(
            Request::ExportProfile {
                name: "default".into(),
            },
            "v",
        ) else {
            panic!("expected a profile bundle");
        };
        assert_eq!(bundle.profile.name, "default");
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
        let mut engine = Engine::new(config);
        assert_eq!(engine.profile_for_app("game"), Some("default".to_string()));
        let (Response::Profiles(list), _) = engine.apply(Request::ListProfiles, "t") else {
            panic!("expected profile list");
        };
        assert_eq!(list.profiles[0].name, "default");
        assert_eq!(engine.macros.get("burst").unwrap().name, "burst");
        assert!(!engine.is_dirty());
    }

    #[test]
    fn import_validates_bind_key_names() {
        let mut engine = Engine::new(layered_config(vec![], vec![]));
        let mut invalid_profile = Profile::new("fresh");
        invalid_profile
            .hypershift
            .insert("KEY_BOGUS".into(), BindAction::Disable);
        let (response, _) = engine.apply(
            Request::ImportProfile {
                profile: invalid_profile,
                macros: vec![],
                rename: None,
                overwrite: false,
            },
            "v",
        );
        let Response::Error { message } = response else {
            panic!("an unknown bind key must reject the import");
        };
        assert!(message.contains("KEY_BOGUS"));
        assert!(
            matches!(
                engine
                    .apply(
                        Request::GetProfile {
                            name: "fresh".into()
                        },
                        "v"
                    )
                    .0,
                Response::Error { .. }
            ),
            "rejected import must not insert the profile"
        );

        let mut valid_profile = Profile::new("fresh");
        valid_profile
            .base
            .insert("KEY_A".into(), key_action(&["KEY_F5"]));
        assert_eq!(
            engine
                .apply(
                    Request::ImportProfile {
                        profile: valid_profile,
                        macros: vec![],
                        rename: None,
                        overwrite: false,
                    },
                    "v",
                )
                .0,
            Response::Ack
        );
        let (Response::Profile(imported), _) = engine.apply(
            Request::GetProfile {
                name: "fresh".into(),
            },
            "v",
        ) else {
            panic!("expected the imported profile");
        };
        assert!(imported.base.contains_key("KEY_A"));
    }

    #[test]
    fn import_validates_macro_step_keys() {
        let mut engine = Engine::new(layered_config(vec![], vec![]));
        let (response, _) = engine.apply(
            Request::ImportProfile {
                profile: Profile::new("fresh"),
                macros: vec![Macro {
                    name: "bad".into(),
                    steps: vec![MacroStep::Press {
                        key_name: "KEY_TPYO".into(),
                    }],
                }],
                rename: None,
                overwrite: false,
            },
            "v",
        );
        let Response::Error { message } = response else {
            panic!("a typo'd macro step must reject the import");
        };
        assert!(message.contains("KEY_TPYO"));
        assert!(!engine.macros.contains_key("bad"));
        assert!(matches!(
            engine
                .apply(
                    Request::GetProfile {
                        name: "fresh".into()
                    },
                    "v"
                )
                .0,
            Response::Error { .. }
        ));
        assert!(!engine.is_dirty());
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
        engine.apply(
            Request::SwitchProfile {
                name: "other".into(),
            },
            "t",
        );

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
                        engine.apply(Request::SwitchProfile { name: profile }, "t");
                    }
                    1 => {
                        let bind = Request::SetBind {
                            profile,
                            layer: [Layer::Base, Layer::Hypershift][pick(2)],
                            key_name: key_name([key, diagonals[pick(4)]][pick(2)]),
                            action: binds[pick(binds.len())].clone(),
                        };
                        engine.apply(bind, "t");
                    }
                    2 => {
                        let mode = [ThumbAxisMode::Four, ThumbAxisMode::Eight][pick(2)];
                        engine.apply(Request::SetThumbAxisMode { profile, mode }, "t");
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
