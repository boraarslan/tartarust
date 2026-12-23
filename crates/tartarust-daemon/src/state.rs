use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use tartarust_ipc::model::{Macro, Profile};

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

pub const DEFAULT_ACTUATION_POINT: u8 = tartarust_ipc::DEFAULT_ACTUATION_POINT;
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
                release_point: DEFAULT_ACTUATION_POINT - DEFAULT_HYSTERESIS,
                second_actuation_point: None,
                second_action: None,
            };
            (index.to_string(), entry)
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalogConfig {
    /// The device only sends frames while pressure changes, so this bounds how
    /// long shutdown can take.
    #[serde(default = "default_poll_interval_ms")]
    pub poll_interval_ms: u64,
    /// Keyed by analog byte index as a string, since TOML table keys are strings.
    /// Missing indices are filled from the built-in map, because an unmapped grid
    /// key is dead in DRIVER mode.
    #[serde(default = "default_analog_keys")]
    pub keys: BTreeMap<String, AnalogKey>,
}

fn default_poll_interval_ms() -> u64 {
    50
}

impl AnalogConfig {
    fn fill_default_keys(&mut self) {
        for (index, analog_key) in default_analog_keys() {
            self.keys.entry(index).or_insert(analog_key);
        }
    }
}

impl Default for AnalogConfig {
    fn default() -> Self {
        AnalogConfig {
            poll_interval_ms: default_poll_interval_ms(),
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

const _: () =
    assert!(DEFAULT_ACTUATION_POINT - DEFAULT_HYSTERESIS == tartarust_ipc::DEFAULT_RELEASE_POINT);

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("reading config {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("parsing config: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("serializing config: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("invalid config: {0}")]
    Invalid(String),
    #[error("writing config {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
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

    pub fn from_toml(toml_text: &str) -> Result<Self, StateError> {
        let mut config: Config = toml::from_str(toml_text)?;
        config.analog.fill_default_keys();
        config.validate()?;
        Ok(config)
    }

    pub fn to_toml(&self) -> Result<String, StateError> {
        Ok(toml::to_string_pretty(self)?)
    }

    pub fn load(path: &Path) -> Result<Self, StateError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Config::from_toml(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!(path = %path.display(), "no config found; using default");
                Ok(Config::default_single())
            }
            Err(source) => Err(StateError::Read {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    /// The temporary file is synced before the rename, or a power loss could leave
    /// an empty config. Rewriting drops any comments in a hand-edited file.
    pub fn save(&self, path: &Path) -> Result<(), StateError> {
        let text = self.to_toml()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| StateError::Write {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let temporary_path = path.with_extension("toml.tmp");
        {
            use std::io::Write as _;
            let mut temporary_file =
                std::fs::File::create(&temporary_path).map_err(|source| StateError::Write {
                    path: temporary_path.clone(),
                    source,
                })?;
            temporary_file
                .write_all(text.as_bytes())
                .map_err(|source| StateError::Write {
                    path: temporary_path.clone(),
                    source,
                })?;
            temporary_file
                .sync_all()
                .map_err(|source| StateError::Write {
                    path: temporary_path.clone(),
                    source,
                })?;
        }
        std::fs::rename(&temporary_path, path).map_err(|source| StateError::Write {
            path: path.to_path_buf(),
            source,
        })?;
        // Makes the rename itself durable.
        if let Some(parent) = path.parent()
            && let Ok(directory) = std::fs::File::open(parent)
        {
            let _ = directory.sync_all();
        }
        Ok(())
    }

    /// Dangling references only warn: IPC deletes can create them, and the daemon
    /// must be able to reload a config it wrote.
    pub fn validate(&self) -> Result<(), StateError> {
        if self.profiles.is_empty() {
            return Err(StateError::Invalid("no profiles defined".into()));
        }
        if !self.profiles.contains_key(&self.default_profile) {
            return Err(StateError::Invalid(format!(
                "default_profile `{}` is not defined",
                self.default_profile
            )));
        }
        for profile in self.profiles.values() {
            for action in profile.base.values().chain(profile.hypershift.values()) {
                use tartarust_ipc::model::BindAction;
                match action {
                    BindAction::Macro { name } if !self.macros.contains_key(name) => {
                        tracing::warn!(
                            profile = %profile.name,
                            %name,
                            "bind references undefined macro (will no-op at runtime)"
                        );
                    }
                    BindAction::SwitchProfile { name } if !self.profiles.contains_key(name) => {
                        tracing::warn!(
                            profile = %profile.name,
                            %name,
                            "bind references undefined profile (will no-op at runtime)"
                        );
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tartarust_ipc::model::{BindAction, Effect, LightingState, Rgb};

    #[test]
    fn roundtrips_through_toml() {
        let mut config = Config::default_single();
        let profile = config.profiles.get_mut("default").unwrap();
        profile.base.insert(
            "KEY_A".into(),
            BindAction::Key {
                keys: vec!["KEY_LEFTCTRL".into(), "KEY_C".into()],
            },
        );
        profile.lighting = LightingState {
            effect: Effect::Static {
                color: Rgb::new(0, 255, 0),
            },
            brightness: 180,
        };
        let text = config.to_toml().unwrap();
        let reloaded = Config::from_toml(&text).unwrap();
        assert_eq!(config, reloaded);
    }

    #[test]
    fn missing_default_profile_rejected() {
        let config = Config {
            default_profile: "nope".into(),
            auto_switch: true,
            tray: true,
            input_mode: InputMode::Digital,
            analog: AnalogConfig::default(),
            profiles: {
                let mut profiles = BTreeMap::new();
                profiles.insert("real".to_string(), Profile::new("real"));
                profiles
            },
            macros: BTreeMap::new(),
        };
        let text = config.to_toml().unwrap();
        assert!(Config::from_toml(&text).is_err());
    }

    #[test]
    fn save_load_roundtrip_via_tempfile() {
        let directory =
            std::env::temp_dir().join(format!("tartarust-cfg-test-{}", std::process::id()));
        let path = directory.join("config.toml");
        let config = Config::default_single();
        config.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(config, loaded);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn load_missing_file_returns_default() {
        let path = Path::new("/nonexistent/tartarust/definitely/not/here.toml");
        let config = Config::load(path).unwrap();
        assert_eq!(config, Config::default_single());
    }

    #[test]
    fn hand_written_minimal_profile_loads() {
        let toml_text = r#"
            default_profile = "default"

            [profiles.default]
            name = "default"

            [profiles.default.base]
            KEY_A = { type = "passthrough" }
        "#;
        let config = Config::from_toml(toml_text).expect("minimal profile should load");
        let profile = &config.profiles["default"];
        assert!(profile.linked_app.is_none());
        assert!(profile.hypershift.is_empty());
        assert_eq!(profile.lighting, LightingState::default());
        assert_eq!(profile.base.len(), 1);
    }

    #[test]
    fn shipped_example_config_parses() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/examples/config.toml");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()));
        let config = Config::from_toml(&text).expect("example config must parse + validate");
        assert!(config.profiles.contains_key(&config.default_profile));
        assert!(config.profiles.contains_key("fps"));
        assert!(config.macros.contains_key("gg_wp"));
        assert_eq!(config.default_profile, "default");
        let default_profile = &config.profiles["default"];
        assert!(
            default_profile.base.is_empty() && default_profile.hypershift.is_empty(),
            "default profile must ship empty"
        );
        assert!(config.profiles.contains_key("test"));
        assert!(
            !config.profiles["test"].base.is_empty(),
            "test profile carries the showcase binds"
        );
    }

    #[test]
    fn config_with_dangling_reference_still_loads() {
        let mut config = Config::default_single();
        config.profiles.get_mut("default").unwrap().base.insert(
            "KEY_A".into(),
            BindAction::SwitchProfile {
                name: "ghost".into(),
            },
        );
        let text = config.to_toml().unwrap();
        let reloaded = Config::from_toml(&text).expect("dangling ref must not brick load");
        assert_eq!(config, reloaded);
    }

    #[test]
    fn tray_defaults_to_true_and_roundtrips() {
        let toml_text = r#"
            default_profile = "default"
            [profiles.default]
            name = "default"
        "#;
        let config = Config::from_toml(toml_text).expect("config without tray must load");
        assert!(config.tray, "tray must default to true when absent");

        let mut config = Config::default_single();
        config.tray = false;
        let reloaded = Config::from_toml(&config.to_toml().unwrap()).unwrap();
        assert!(!reloaded.tray);
        assert_eq!(config, reloaded);
    }

    #[test]
    fn input_mode_defaults_to_digital_and_analog_optional() {
        let toml_text = r#"
            default_profile = "default"
            [profiles.default]
            name = "default"
        "#;
        let config = Config::from_toml(toml_text).expect("config without analog fields must load");
        assert_eq!(config.input_mode, InputMode::Digital);
        assert_eq!(config.analog.keys, default_analog_keys());
        assert_eq!(config.analog.keys.len(), 20);
        assert_eq!(config.analog.keys["0"].key_name, "KEY_1");
        assert_eq!(config.analog.keys["19"].key_name, "KEY_SPACE");
        assert_eq!(config.analog.poll_interval_ms, 50);
    }

    #[test]
    fn partial_analog_map_merges_with_builtin() {
        let toml_text = r#"
            default_profile = "default"
            input_mode = "analog"
            [analog.keys.0]
            key = "KEY_GRAVE"
            actuation_point = 0x40
            [profiles.default]
            name = "default"
        "#;
        let config = Config::from_toml(toml_text).expect("partial analog map must load");
        assert_eq!(config.analog.keys.len(), 20);
        let first_key = &config.analog.keys["0"];
        assert_eq!(first_key.key_name, "KEY_GRAVE");
        assert_eq!(first_key.actuation_point, 0x40);
        assert_eq!(first_key.release_point, 0x40 - DEFAULT_HYSTERESIS);
        let spacebar_key = &config.analog.keys["19"];
        assert_eq!(spacebar_key.key_name, "KEY_SPACE");
        assert_eq!(spacebar_key.actuation_point, DEFAULT_ACTUATION_POINT);
    }

    #[test]
    fn analog_section_parses() {
        let toml_text = r#"
            default_profile = "default"
            input_mode = "analog"

            [analog]
            poll_interval_ms = 20

            [analog.keys.5]
            key = "KEY_Q"
            actuation_point = 0x60
            release_point = 0x50

            [analog.keys.6]
            key = "KEY_W"
            actuation_point = 0x40
            release_point = 0x30
            second_actuation_point = 0xC0
            second_action = "KEY_LEFTSHIFT"

            [profiles.default]
            name = "default"
        "#;
        let config = Config::from_toml(toml_text).expect("analog config must parse");
        assert_eq!(config.input_mode, InputMode::Analog);
        assert_eq!(config.analog.poll_interval_ms, 20);
        assert_eq!(config.analog.keys.len(), 20);

        let q_key = &config.analog.keys["5"];
        assert_eq!(q_key.key_name, "KEY_Q");
        assert_eq!(q_key.actuation_point, 0x60);
        assert_eq!(q_key.release_point, 0x50);
        assert!(q_key.second_actuation_point.is_none());

        let w_key = &config.analog.keys["6"];
        assert_eq!(w_key.second_actuation_point, Some(0xC0));
        assert_eq!(w_key.second_action.as_deref(), Some("KEY_LEFTSHIFT"));
    }

    #[test]
    fn analog_key_thresholds_default() {
        let toml_text = r#"
            default_profile = "default"
            input_mode = "analog"
            [analog.keys.0]
            key = "KEY_Z"
            [profiles.default]
            name = "default"
        "#;
        let config = Config::from_toml(toml_text).expect("minimal analog key must load");
        let analog_key = &config.analog.keys["0"];
        assert_eq!(analog_key.actuation_point, DEFAULT_ACTUATION_POINT);
        assert_eq!(
            analog_key.release_point,
            DEFAULT_ACTUATION_POINT - DEFAULT_HYSTERESIS
        );
    }

    #[test]
    fn analog_key_omitted_release_derives_from_custom_actuation() {
        let toml_text = r#"
            default_profile = "default"
            input_mode = "analog"
            [analog.keys.5]
            key = "KEY_Q"
            actuation_point = 0x30
            [profiles.default]
            name = "default"
        "#;
        let config = Config::from_toml(toml_text).expect("light-trigger analog key must load");
        let analog_key = &config.analog.keys["5"];
        assert_eq!(analog_key.actuation_point, 0x30);
        assert_eq!(
            analog_key.release_point,
            0x30 - DEFAULT_HYSTERESIS,
            "omitted release_point must derive from the entry's own actuation point"
        );

        let toml_text = r#"
            default_profile = "default"
            input_mode = "analog"
            [analog.keys.5]
            key = "KEY_Q"
            actuation_point = 0x30
            release_point = 0x18
            [profiles.default]
            name = "default"
        "#;
        let config = Config::from_toml(toml_text).unwrap();
        assert_eq!(config.analog.keys["5"].release_point, 0x18);

        let toml_text = r#"
            default_profile = "default"
            input_mode = "analog"
            [analog.keys.5]
            key = "KEY_Q"
            actuation_point = 0x08
            [profiles.default]
            name = "default"
        "#;
        let config = Config::from_toml(toml_text).unwrap();
        assert_eq!(config.analog.keys["5"].release_point, 1);
    }

    #[test]
    fn analog_config_roundtrips_through_toml() {
        let mut config = Config::default_single();
        config.input_mode = InputMode::Analog;
        config.analog.poll_interval_ms = 33;
        config.analog.keys.insert(
            "7".to_string(),
            AnalogKey {
                key_name: "KEY_E".into(),
                actuation_point: 0x70,
                release_point: 0x55,
                second_actuation_point: Some(0xD0),
                second_action: Some("KEY_LEFTCTRL".into()),
            },
        );
        let text = config.to_toml().unwrap();
        let reloaded = Config::from_toml(&text).unwrap();
        assert_eq!(config, reloaded);
    }
}
