mod key_catalog;
mod keys;
mod mock;
mod naming;

use std::collections::BTreeSet;

pub use tartarust_ipc::model::{
    BindAction, DeviceInfo, Effect, Layer, LightingState, MAX_MACRO_DELAY_MS, Macro, MacroStep,
    Profile, Rgb, ThumbAxisMode, WaveDirection,
};
pub use tartarust_ipc::{DaemonStatus, ProfileSummary};

pub use key_catalog::{SearchEntry, key_label, search_index, title_case_key};
pub use keys::{GRID_KEY_COUNT, GRID_ROWS, KeyId, ThumbDirection, WheelDirection};
pub use mock::mock_state;
pub use naming::{adjust_index_after_remove, unique_name};

pub fn bind_label(action: Option<&BindAction>) -> String {
    match action {
        None | Some(BindAction::Passthrough) => "Default".into(),
        Some(BindAction::Key { keys }) => keys
            .iter()
            .map(|key_name| key_label(key_name))
            .collect::<Vec<_>>()
            .join(" + "),
        Some(BindAction::MouseButton { button }) => key_label(button),
        Some(BindAction::Macro { name } | BindAction::SwitchProfile { name }) => name.clone(),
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

#[derive(Clone, Debug, PartialEq)]
pub struct AppState {
    pub offline: bool,
    /// Why the daemon could not be started.
    pub start_failure: Option<String>,
    pub status: Option<DaemonStatus>,
    /// As old as the last full load, so `connected` does not follow a replug.
    pub device: DeviceInfo,

    pub profiles: Vec<ProfileSummary>,
    pub active_profile: usize,
    pub profile: Profile,
    /// Macros listed by the daemon have no steps until their body is fetched.
    pub macros: Vec<Macro>,
    /// Names of the macros whose body is known, which tells a macro that is still
    /// loading from an empty one.
    pub macros_loaded: BTreeSet<String>,

    pub edit_layer: Layer,
    pub selected_key: Option<KeyId>,
    pub selected_macro: usize,

    /// Set while a profile switch is in flight. Binds must not be written then, since
    /// they would go to the profile that is being left.
    pub switching: bool,
    /// Counts profile switches, so that one overtaken by a newer switch can tell.
    pub switch_generation: u64,
    pub unsaved: bool,
}

impl AppState {
    pub fn bind_for(&self, key_id: KeyId, layer: Layer) -> Option<BindAction> {
        self.profile.layer(layer).get(key_id.evdev_name()?).cloned()
    }

    /// Edits the current layer. Inputs without a key name are ignored.
    pub fn set_bind(&mut self, key_id: KeyId, action: Option<BindAction>) {
        let Some(key_name) = key_id.evdev_name() else {
            return;
        };
        let binds = self.profile.layer_mut(self.edit_layer);
        match action {
            Some(action) => binds.insert(key_name.to_string(), action),
            None => binds.remove(key_name),
        };
    }

    pub fn has_profile_named(&self, name: &str) -> bool {
        self.profiles.iter().any(|profile| profile.name == name)
    }

    pub fn default_profile_name(&self) -> Option<&str> {
        self.status
            .as_ref()
            .map(|status| status.default_profile.as_str())
    }

    pub fn auto_switch(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|status| status.auto_switch)
    }

    pub fn open_macro(&self) -> Option<&Macro> {
        self.macros.get(self.selected_macro)
    }

    pub fn has_macro_named(&self, name: &str) -> bool {
        self.macros.iter().any(|listed| listed.name == name)
    }

    /// Offline, every macro is local and therefore complete.
    pub fn is_macro_loaded(&self, name: &str) -> bool {
        self.offline || self.macros_loaded.contains(name)
    }
}
