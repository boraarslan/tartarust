mod key_catalog;
mod keys;
mod naming;
mod sample;
mod session;

use std::sync::Arc;

use tartarust_ipc::client::RequestWriter;
use tartarust_ipc::config::AnalogKey;
pub use tartarust_ipc::model::{
    BindAction, Effect, Layer, LightingState, MAX_MACRO_DELAY_MS, Macro, MacroStep, Profile, Rgb,
    ThumbAxisMode, WaveDirection,
};
use tartarust_ipc::{Config, KeypadState, MacroName, Problem, ProfileName, Refusal, ServerMessage};

pub use key_catalog::{SearchEntry, key_label, search_index, title_case_key};
pub use keys::{GRID_KEY_COUNT, GRID_ROWS, KeyId, ThumbDirection, WheelDirection};
pub use naming::unique_name;
use sample::sample_state;
use session::Session;
pub use session::{Link, Reply};

pub fn bind_label(action: Option<&BindAction>) -> String {
    match action {
        None | Some(BindAction::Passthrough) => "Default".into(),
        Some(BindAction::Key { keys }) => keys
            .iter()
            .map(|key| key_label(*key))
            .collect::<Vec<_>>()
            .join(" + "),
        Some(BindAction::MouseButton { button }) => key_label(*button),
        Some(BindAction::Macro { name }) => name.to_string(),
        Some(BindAction::SwitchProfile { name }) => name.to_string(),
        Some(BindAction::LaunchProgram { command }) => command.first().cloned().unwrap_or_default(),
        Some(BindAction::Hypershift) => "Hypershift".into(),
        Some(BindAction::Disable) => "Disabled".into(),
    }
}

/// What a cap does now, or empty when its printed legend already says so.
pub fn cap_function(key_id: KeyId, action: Option<&BindAction>) -> String {
    match (action, key_id) {
        (Some(action), _) if *action != BindAction::Passthrough => bind_label(Some(action)),
        (_, KeyId::Thumb(ThumbDirection::North)) => "↑".into(),
        (_, KeyId::Thumb(ThumbDirection::East)) => "→".into(),
        (_, KeyId::Thumb(ThumbDirection::South)) => "↓".into(),
        (_, KeyId::Thumb(ThumbDirection::West)) => "←".into(),
        _ => String::new(),
    }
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
    pub problems: Vec<Problem>,
    pub active_profile: ProfileName,
    pub config: Config,
    pub unsaved: bool,

    /// The profile on the screens. The keypad can use another one.
    pub opened_profile: ProfileName,
    pub edit_layer: Layer,
    pub selected_key: Option<KeyId>,
    pub selected_macro: Option<MacroName>,
}

impl AppState {
    pub fn new() -> Self {
        let config = Config::default_single();
        Self {
            link: Link::Connecting,
            connection: None,
            start_failure: None,
            refusal: None,
            session: Session::default(),
            daemon_build: None,
            keypad: KeypadState::default(),
            problems: Vec::new(),
            active_profile: config.default_profile.clone(),
            opened_profile: config.default_profile.clone(),
            config,
            unsaved: false,
            edit_layer: Layer::Base,
            selected_key: None,
            selected_macro: None,
        }
    }

    pub fn sample() -> Self {
        let mut state = Self::new();
        state.receive(ServerMessage::State(Box::new(sample_state())));
        state.link = Link::Sample;
        state
    }

    pub fn profile(&self) -> &Profile {
        &self.config.profiles[&self.opened_profile]
    }

    pub fn bind_for(&self, key_id: KeyId, layer: Layer) -> Option<BindAction> {
        self.profile()
            .layer(layer)
            .get(key_id.evdev_name()?)
            .cloned()
    }

    pub fn open_macro(&self) -> Option<&Macro> {
        let selected = self.selected_macro.as_ref();
        selected
            .and_then(|name| self.config.macros.get(name))
            .or_else(|| self.config.macros.values().next())
    }

    /// Each with its position in the pressure report.
    pub fn analog_keys(&self) -> impl Iterator<Item = (u8, &AnalogKey)> {
        self.config
            .analog
            .keys
            .iter()
            .filter_map(|(index, key)| Some((index.parse().ok()?, key)))
    }
}
