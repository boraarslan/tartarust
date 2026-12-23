//! What the daemon keeps in its config file. Clients get the same types.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::{Macro, Profile};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub default_profile: String,
    #[serde(default = "default_auto_switch")]
    pub auto_switch: bool,
    // TOML requires every scalar field to come before the table-valued ones below.
    #[serde(default = "default_tray")]
    pub tray: bool,
    #[serde(default)]
    pub input_mode: InputMode,
    #[serde(default)]
    pub analog: AnalogConfig,
    pub profiles: BTreeMap<String, Profile>,
    #[serde(default)]
    pub macros: BTreeMap<String, Macro>,
}

fn default_auto_switch() -> bool {
    true
}

fn default_tray() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    #[default]
    Digital,
    Analog,
}

pub const DEFAULT_ACTUATION_POINT: u8 = 0x60;
pub const DEFAULT_RELEASE_POINT: u8 = DEFAULT_ACTUATION_POINT - DEFAULT_HYSTERESIS;
pub const DEFAULT_HYSTERESIS: u8 = 0x10;

/// Analog frame byte index to grid key, identical across units (hardware
/// confirmed). The thumb button, thumbpad and wheel have no pressure byte.
#[rustfmt::skip]
const DEFAULT_ANALOG_MAP: [&str; 20] = [
    "KEY_1", "KEY_2", "KEY_3", "KEY_4", "KEY_5",
    "KEY_TAB", "KEY_Q", "KEY_W", "KEY_E", "KEY_R",
    "KEY_CAPSLOCK", "KEY_A", "KEY_S", "KEY_D", "KEY_F",
    "KEY_LEFTSHIFT", "KEY_Z", "KEY_X", "KEY_C",
    "KEY_SPACE",
];

pub fn default_analog_keys() -> BTreeMap<String, AnalogKey> {
    DEFAULT_ANALOG_MAP
        .iter()
        .enumerate()
        .map(|(index, key_name)| {
            let entry = AnalogKey {
                key_name: (*key_name).to_string(),
                actuation_point: DEFAULT_ACTUATION_POINT,
                release_point: DEFAULT_RELEASE_POINT,
                second_actuation_point: None,
                second_action: None,
            };
            (index.to_string(), entry)
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalogConfig {
    /// Keyed by analog byte index as a string, since TOML table keys are strings.
    /// Missing indices are filled from the built-in map, because an unmapped grid
    /// key is dead in DRIVER mode.
    #[serde(default = "default_analog_keys")]
    pub keys: BTreeMap<String, AnalogKey>,
}

impl AnalogConfig {
    pub fn fill_default_keys(&mut self) {
        for (index, analog_key) in default_analog_keys() {
            self.keys.entry(index).or_insert(analog_key);
        }
    }
}

impl Default for AnalogConfig {
    fn default() -> Self {
        AnalogConfig {
            keys: default_analog_keys(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnalogKey {
    #[serde(rename = "key")]
    pub key_name: String,
    pub actuation_point: u8,
    /// When omitted, derived from this entry's own `actuation_point`.
    pub release_point: u8,
    /// The second action fires in addition to the primary, and only when both
    /// second-step fields are set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_actuation_point: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_action: Option<String>,
}

impl AnalogKey {
    pub fn is_custom(&self) -> bool {
        self.actuation_point != DEFAULT_ACTUATION_POINT
            || self.release_point != DEFAULT_RELEASE_POINT
            || self.second_actuation_point.is_some()
            || self.second_action.is_some()
    }
}

fn default_actuation_point() -> u8 {
    DEFAULT_ACTUATION_POINT
}

/// Exists because a serde `default` function cannot see sibling fields, and an
/// omitted `release_point` derives from `actuation_point`.
#[derive(Deserialize)]
struct AnalogKeyRaw {
    #[serde(rename = "key")]
    key_name: String,
    #[serde(default = "default_actuation_point")]
    actuation_point: u8,
    #[serde(default)]
    release_point: Option<u8>,
    #[serde(default)]
    second_actuation_point: Option<u8>,
    #[serde(default)]
    second_action: Option<String>,
}

impl<'deserializer> Deserialize<'deserializer> for AnalogKey {
    fn deserialize<SerdeDeserializer>(
        deserializer: SerdeDeserializer,
    ) -> Result<Self, SerdeDeserializer::Error>
    where
        SerdeDeserializer: serde::Deserializer<'deserializer>,
    {
        let raw_key = AnalogKeyRaw::deserialize(deserializer)?;
        // A release point of 0 could never fire, since pressure is a u8.
        let release_point = raw_key
            .release_point
            .unwrap_or_else(|| raw_key.actuation_point.saturating_sub(DEFAULT_HYSTERESIS))
            .max(1);
        Ok(AnalogKey {
            key_name: raw_key.key_name,
            actuation_point: raw_key.actuation_point,
            release_point,
            second_actuation_point: raw_key.second_actuation_point,
            second_action: raw_key.second_action,
        })
    }
}

impl Config {
    pub fn default_single() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert("default".to_string(), Profile::new("default"));
        Config {
            default_profile: "default".to_string(),
            auto_switch: default_auto_switch(),
            tray: default_tray(),
            input_mode: InputMode::Digital,
            analog: AnalogConfig::default(),
            profiles,
            macros: BTreeMap::new(),
        }
    }
}
