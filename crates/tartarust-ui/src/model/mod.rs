mod controls;
mod key_catalog;
mod naming;
mod sample;
mod session;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use tartarust_ipc::client::RequestWriter;
pub use tartarust_ipc::model::{
    BindAction, Effect, Layer, MAX_MACRO_DELAY_MS, Macro, MacroStep, NagaProfile, Profile, Rgb,
    ThumbAxisMode, WaveDirection,
};
use tartarust_ipc::{
    Config, ControlId, DeviceAction, DockState, FocusState, KeypadState, MacroName, MouseLink,
    NagaPresence, NagaState, Problem, ProfileName, Refusal, RemappedDevice, ScrollMode,
    ServerMessage, StoredSetting, UnsavedPart, WindowClass,
};

pub use controls::{Legend, LegendTone, control_name, factory_legend};
pub use key_catalog::{KeyCategory, SearchEntry, key_label, search_index};
pub use naming::unique_name;
use sample::sample_state;
use session::Session;
pub use session::{Link, Reply};

use crate::drawing::PartId;

pub fn bind_label(action: &BindAction) -> String {
    match action {
        BindAction::Passthrough => "Default".into(),
        BindAction::Key { keys } => {
            let keys: Vec<String> = keys.iter().map(|key| key_label(*key)).collect();
            keys.join("+")
        }
        BindAction::MouseButton { button } => key_label(*button),
        BindAction::Macro { name } => name.to_string(),
        BindAction::SwitchProfile { name } => name.to_string(),
        BindAction::LaunchProgram { command } => command.first().cloned().unwrap_or_default(),
        BindAction::Device(action) => device_action_label(*action).into(),
        BindAction::Hypershift => "Hypershift".into(),
        BindAction::Disable => "Off".into(),
    }
}

/// Short enough for a keycap.
pub fn device_action_label(action: DeviceAction) -> &'static str {
    match action {
        DeviceAction::NextScrollMode => "Next mode",
        DeviceAction::SetScrollMode { mode } => match mode {
            ScrollMode::Tactile => "Tactile",
            ScrollMode::FreeSpin => "Free spin",
            ScrollMode::PrecisionTactile => "Precision",
        },
        DeviceAction::NextDpiStage => "Next DPI",
        DeviceAction::DpiStageUp => "DPI up",
        DeviceAction::DpiStageDown => "DPI down",
    }
}

/// What the screens show of one device.
pub struct DeviceView {
    /// The profile on the screens. The device can use another one.
    pub opened_profile: ProfileName,
    pub active_profile: ProfileName,
    pub selected: Option<PartId>,
}

pub struct AppState {
    pub link: Link,
    pub connection: Option<Arc<RequestWriter>>,
    /// Why the daemon could not be started.
    pub start_failure: Option<String>,
    /// Why the daemon did not do what it was asked for last.
    pub refusal: Option<Refusal>,
    session: Session,

    // The daemon's state. The settings already contain the edits that it has not answered yet.
    pub daemon_build: Option<String>,
    pub keypad: KeypadState,
    pub naga: NagaState,
    pub dock: Option<DockState>,
    pub problems: Vec<Problem>,
    pub focus: FocusState,
    pub config: Config,
    pub unsaved: BTreeSet<UnsavedPart>,

    keypad_view: DeviceView,
    naga_view: DeviceView,
    pub edit_layer: Layer,
    pub selected_macro: Option<MacroName>,
}

impl AppState {
    pub fn new() -> Self {
        let config = Config::default_single();
        let view = |device| {
            let profile = config.default_profile(device);
            DeviceView {
                opened_profile: profile.clone(),
                active_profile: profile.clone(),
                selected: None,
            }
        };
        Self {
            link: Link::Connecting,
            connection: None,
            start_failure: None,
            refusal: None,
            session: Session::default(),
            daemon_build: None,
            keypad: KeypadState::default(),
            naga: NagaState {
                active_profile: config.naga.default_profile.clone(),
                presence: NagaPresence::Absent,
                mouse: None,
                waiting: Vec::new(),
            },
            dock: None,
            problems: Vec::new(),
            focus: FocusState::default(),
            keypad_view: view(RemappedDevice::Tartarus),
            naga_view: view(RemappedDevice::Naga),
            config,
            unsaved: BTreeSet::new(),
            edit_layer: Layer::Base,
            selected_macro: None,
        }
    }

    pub fn sample() -> Self {
        let mut state = Self::new();
        state.receive(ServerMessage::State(Box::new(sample_state())));
        state.link = Link::Sample;
        state
    }

    pub fn view(&self, device: RemappedDevice) -> &DeviceView {
        match device {
            RemappedDevice::Tartarus => &self.keypad_view,
            RemappedDevice::Naga => &self.naga_view,
        }
    }

    pub fn view_mut(&mut self, device: RemappedDevice) -> &mut DeviceView {
        match device {
            RemappedDevice::Tartarus => &mut self.keypad_view,
            RemappedDevice::Naga => &mut self.naga_view,
        }
    }

    /// A restart then uses the changed config file, and the edits go into a copy.
    pub fn restart_sets_edits_aside(&self) -> bool {
        !self.unsaved.is_empty() && self.problems.contains(&Problem::ConfigEditedByHand)
    }

    /// The app that had the focus before this window, if a profile of the device can be linked to it.
    pub fn linkable_app(&self, device: RemappedDevice) -> Option<&WindowClass> {
        let FocusState::Watching { last_window } = &self.focus else {
            return None;
        };
        let app = last_window.as_ref()?;
        let is_free = self.config.linked_profile(device, app).is_none();
        is_free.then_some(app)
    }

    /// The mouse charges on the dock. Both show that as a colour, and no other light.
    pub fn shows_charge(&self) -> bool {
        let is_docked = self.naga.presence
            == NagaPresence::Online {
                link: MouseLink::Dock,
            };
        is_docked
            && self
                .naga
                .mouse
                .as_ref()
                .is_some_and(|mouse| mouse.is_charging)
    }

    /// The opened one of the keypad.
    pub fn profile(&self) -> &Profile {
        &self.config.tartarus.profiles[&self.keypad_view.opened_profile]
    }

    pub fn naga_profile(&self) -> &NagaProfile {
        &self.config.naga.profiles[&self.naga_view.opened_profile]
    }

    /// Of the opened profile.
    pub fn binds(&self, device: RemappedDevice, layer: Layer) -> &BTreeMap<ControlId, BindAction> {
        match (device, layer) {
            (RemappedDevice::Tartarus, _) => self.profile().layer(layer),
            (RemappedDevice::Naga, Layer::Base) => &self.naga_profile().base,
            (RemappedDevice::Naga, Layer::Hypershift) => &self.naga_profile().hypershift,
        }
    }

    pub fn profiles(&self, device: RemappedDevice) -> Vec<(&ProfileName, Option<&WindowClass>)> {
        match device {
            RemappedDevice::Tartarus => {
                let profiles = self.config.tartarus.profiles.iter();
                profiles
                    .map(|(name, profile)| (name, profile.linked_app.as_ref()))
                    .collect()
            }
            RemappedDevice::Naga => {
                let profiles = self.config.naga.profiles.iter();
                profiles
                    .map(|(name, profile)| (name, profile.linked_app.as_ref()))
                    .collect()
            }
        }
    }

    /// What the mouse has stored, and instead of that what waits for the next save.
    pub fn stored_settings(&self) -> Vec<StoredSetting> {
        let waiting = self.naga.waiting.iter().map(|waiting| &waiting.setting);
        let mouse = self.naga.mouse.iter();
        let stored = mouse.flat_map(|mouse| &mouse.stored).filter(|stored| {
            let mut waiting = waiting.clone();
            waiting.all(|waiting| waiting.kind() != stored.kind())
        });
        stored.chain(waiting.clone()).cloned().collect()
    }

    pub fn open_macro(&self) -> Option<(&MacroName, &Macro)> {
        let selected = self.selected_macro.as_ref();
        selected
            .and_then(|name| self.config.macros.get_key_value(name))
            .or_else(|| self.config.macros.first_key_value())
    }
}
