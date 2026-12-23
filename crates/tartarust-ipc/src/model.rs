use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    Base,
    Hypershift,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThumbAxisMode {
    #[default]
    Eight,
    Four,
}

/// Keys and buttons are evdev `KEY_*` / `BTN_*` names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BindAction {
    Key {
        /// A chord, pressed in order and released in reverse.
        keys: Vec<String>,
    },
    MouseButton {
        button: String,
    },
    Macro {
        name: String,
    },
    SwitchProfile {
        name: String,
    },
    LaunchProgram {
        /// The executable followed by its arguments.
        command: Vec<String>,
    },
    /// The Hypershift trigger is whatever key this is bound to in a profile's base layer.
    Hypershift,
    Disable,
    Passthrough,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "effect", rename_all = "snake_case")]
pub enum Effect {
    None,
    Static {
        color: Rgb,
    },
    Breathing {
        /// No colors means random, one single, two dual.
        colors: Vec<Rgb>,
    },
    #[default]
    Spectrum,
    Wave {
        direction: WaveDirection,
    },
    Reactive {
        /// 1 to 4.
        speed: u8,
        color: Rgb,
    },
    Starlight {
        speed: u8,
        /// No colors means random, one single, two dual.
        colors: Vec<Rgb>,
    },
    Custom {
        /// The keys 01 to 19, the wheel and the key 20. Missing entries are off.
        frame: Vec<Rgb>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaveDirection {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgb {
    #[serde(rename = "r")]
    pub red: u8,
    #[serde(rename = "g")]
    pub green: u8,
    #[serde(rename = "b")]
    pub blue: u8,
}

impl Rgb {
    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightingState {
    pub effect: Effect,
    pub brightness: u8,
}

impl Default for LightingState {
    fn default() -> Self {
        LightingState {
            effect: Effect::default(),
            brightness: 255,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum MacroStep {
    Press {
        #[serde(rename = "key")]
        key_name: String,
    },
    Release {
        #[serde(rename = "key")]
        key_name: String,
    },
    Delay {
        #[serde(rename = "ms")]
        milliseconds: u64,
    },
}

/// 24 hours. The config file and export bundles are TOML, whose integers are `i64`: a larger delay
/// would be accepted as JSON over IPC and then make every later config save fail.
pub const MAX_MACRO_DELAY_MS: u64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Macro {
    /// May be omitted in a hand-written table: map-keyed consumers overwrite it with the table key.
    #[serde(default)]
    pub name: String,
    pub steps: Vec<MacroStep>,
}

impl Macro {
    /// Key names are not checked here; the daemon does that.
    pub fn validate(&self) -> Result<(), String> {
        for step in &self.steps {
            if let MacroStep::Delay { milliseconds } = step
                && *milliseconds > MAX_MACRO_DELAY_MS
            {
                return Err(format!(
                    "macro \"{}\": delay of {milliseconds} ms exceeds the maximum of {MAX_MACRO_DELAY_MS} ms",
                    self.name
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Profile {
    /// May be omitted in a hand-written table: config load and bundle parse overwrite it with the
    /// map key.
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_app: Option<String>,
    #[serde(default)]
    pub base: BTreeMap<String, BindAction>,
    #[serde(default)]
    pub hypershift: BTreeMap<String, BindAction>,
    #[serde(default)]
    pub lighting: LightingState,
    #[serde(default)]
    pub thumb_axis_mode: ThumbAxisMode,
}

impl Profile {
    pub fn new(name: impl Into<String>) -> Self {
        Profile {
            name: name.into(),
            linked_app: None,
            base: BTreeMap::new(),
            hypershift: BTreeMap::new(),
            lighting: LightingState::default(),
            thumb_axis_mode: ThumbAxisMode::default(),
        }
    }

    pub fn layer(&self, layer: Layer) -> &BTreeMap<String, BindAction> {
        match layer {
            Layer::Base => &self.base,
            Layer::Hypershift => &self.hypershift,
        }
    }

    pub fn layer_mut(&mut self, layer: Layer) -> &mut BTreeMap<String, BindAction> {
        match layer {
            Layer::Base => &mut self.base,
            Layer::Hypershift => &mut self.hypershift,
        }
    }
}

pub const PROFILE_EXPORT_FORMAT: &str = "tartarust-profile";
/// Bump when the bundle shape changes.
pub const PROFILE_EXPORT_VERSION: u32 = 1;

/// Field order matters: TOML needs the scalar fields before the tables.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileExport {
    pub format: String,
    pub version: u32,
    pub profile: Profile,
    #[serde(default)]
    pub macros: Vec<Macro>,
}

impl ProfileExport {
    pub fn new(profile: Profile, macros: Vec<Macro>) -> Self {
        ProfileExport {
            format: PROFILE_EXPORT_FORMAT.to_string(),
            version: PROFILE_EXPORT_VERSION,
            profile,
            macros,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        Self::check_envelope(&self.format, self.version)
    }

    /// Separate from `validate` so it can run before a full parse: a bundle from a newer build may
    /// not deserialize at all.
    pub fn check_envelope(format: &str, version: u32) -> Result<(), String> {
        if format != PROFILE_EXPORT_FORMAT {
            return Err(format!(
                "not a {PROFILE_EXPORT_FORMAT} bundle (format = \"{format}\")"
            ));
        }
        if version > PROFILE_EXPORT_VERSION {
            return Err(format!(
                "bundle version {version} is newer than this build supports ({PROFILE_EXPORT_VERSION}) — upgrade tartarust"
            ));
        }
        Ok(())
    }
}

/// Sorted, so exports are deterministic.
pub fn referenced_macro_names(profile: &Profile) -> BTreeSet<String> {
    profile
        .base
        .values()
        .chain(profile.hypershift.values())
        .filter_map(|action| match action {
            BindAction::Macro { name } => Some(name.clone()),
            _ => None,
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub firmware: Option<String>,
    pub serial: Option<String>,
    pub connected: bool,
}

/// In eight-way mode a thumb-stick diagonal is emitted as a chord of its two cardinals.
///
/// The diagonal key names are unconfirmed placeholders pending a `discover-keys` pass on hardware.
/// Keep them in step with `KeyId::evdev` in tartarust-ui.
pub const THUMB_DIAGONAL_CARDINALS: [(&str, [&str; 2]); 4] = [
    ("KEY_HOME", ["KEY_UP", "KEY_LEFT"]),
    ("KEY_PAGEUP", ["KEY_UP", "KEY_RIGHT"]),
    ("KEY_END", ["KEY_DOWN", "KEY_LEFT"]),
    ("KEY_PAGEDOWN", ["KEY_DOWN", "KEY_RIGHT"]),
];

pub fn thumb_diagonal_cardinals(name: &str) -> Option<[&'static str; 2]> {
    THUMB_DIAGONAL_CARDINALS
        .iter()
        .find(|(diagonal, _)| *diagonal == name)
        .map(|(_, cardinals)| *cardinals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macro_validate_caps_delay() {
        let mut macro_definition = Macro {
            name: "m".into(),
            steps: vec![MacroStep::Delay {
                milliseconds: MAX_MACRO_DELAY_MS,
            }],
        };
        assert_eq!(macro_definition.validate(), Ok(()));
        macro_definition.steps.push(MacroStep::Delay {
            milliseconds: MAX_MACRO_DELAY_MS + 1,
        });
        let error = macro_definition.validate().unwrap_err();
        assert!(
            error.contains("delay"),
            "want a delay-cap error, got: {error}"
        );
    }
}
