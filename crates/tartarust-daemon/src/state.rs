use std::path::{Path, PathBuf};

use tartarust_ipc::config::Config;

use crate::settings::InvalidSettings;

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("reading config {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("line {line}: {message}")]
    Parse { line: usize, message: String },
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

impl From<StateError> for InvalidSettings {
    fn from(error: StateError) -> Self {
        match error {
            StateError::Parse { line, message } => InvalidSettings {
                line: Some(line),
                reason: message,
            },
            other => InvalidSettings {
                line: None,
                reason: other.to_string(),
            },
        }
    }
}

pub fn parse(toml_text: &str) -> Result<Config, StateError> {
    let mut config: Config = toml::from_str(toml_text).map_err(|error| {
        let position = error.span().map_or(0, |span| span.start);
        StateError::Parse {
            line: toml_text[..position].matches('\n').count() + 1,
            message: error.message().to_string(),
        }
    })?;
    config.analog.fill_default_keys();
    validate(&config)?;
    Ok(config)
}

pub fn load(path: &Path) -> Result<Config, StateError> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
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
pub fn save(config: &Config, path: &Path) -> Result<(), StateError> {
    let text = toml::to_string_pretty(config)?;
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
fn validate(config: &Config) -> Result<(), StateError> {
    if config.profiles.is_empty() {
        return Err(StateError::Invalid("no profiles defined".into()));
    }
    if !config.profiles.contains_key(&config.default_profile) {
        return Err(StateError::Invalid(format!(
            "default_profile `{}` is not defined",
            config.default_profile
        )));
    }
    for profile in config.profiles.values() {
        for action in profile.base.values().chain(profile.hypershift.values()) {
            use tartarust_ipc::model::BindAction;
            match action {
                BindAction::Macro { name } if !config.macros.contains_key(name) => {
                    tracing::warn!(
                        profile = %profile.name,
                        %name,
                        "bind references undefined macro (will no-op at runtime)"
                    );
                }
                BindAction::SwitchProfile { name } if !config.profiles.contains_key(name) => {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tartarust_ipc::config::{
        AnalogConfig, AnalogKey, DEFAULT_ACTUATION_POINT, DEFAULT_HYSTERESIS, InputMode,
        default_analog_keys,
    };
    use tartarust_ipc::model::{BindAction, Effect, LightingState, Rgb};
    use tartarust_ipc::{KeyCode, Profile};

    #[test]
    fn roundtrips_through_toml() {
        let mut config = Config::default_single();
        let profile = config.profiles.get_mut("default").unwrap();
        profile.base.insert(
            "KEY_A".into(),
            BindAction::Key {
                keys: vec![KeyCode::KEY_LEFTCTRL.into(), KeyCode::KEY_C.into()],
            },
        );
        profile.lighting = LightingState {
            effect: Effect::Static {
                color: Rgb::new(0, 255, 0),
            },
            brightness: 180,
        };
        let text = toml::to_string_pretty(&config).unwrap();
        let reloaded = parse(&text).unwrap();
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
                profiles.insert("real".into(), Profile::new("real"));
                profiles
            },
            macros: BTreeMap::new(),
        };
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(parse(&text).is_err());
    }

    #[test]
    fn save_load_roundtrip_via_tempfile() {
        let directory =
            std::env::temp_dir().join(format!("tartarust-cfg-test-{}", std::process::id()));
        let path = directory.join("config.toml");
        let config = Config::default_single();
        save(&config, &path).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(config, loaded);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn load_missing_file_returns_default() {
        let path = Path::new("/nonexistent/tartarust/definitely/not/here.toml");
        let config = load(path).unwrap();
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
        let config = parse(toml_text).expect("minimal profile should load");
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
        let config = parse(&text).expect("example config must parse + validate");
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
        let text = toml::to_string_pretty(&config).unwrap();
        let reloaded = parse(&text).expect("dangling ref must not brick load");
        assert_eq!(config, reloaded);
    }

    #[test]
    fn tray_defaults_to_true_and_roundtrips() {
        let toml_text = r#"
            default_profile = "default"
            [profiles.default]
            name = "default"
        "#;
        let config = parse(toml_text).expect("config without tray must load");
        assert!(config.tray, "tray must default to true when absent");

        let mut config = Config::default_single();
        config.tray = false;
        let reloaded = parse(&toml::to_string_pretty(&config).unwrap()).unwrap();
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
        let config = parse(toml_text).expect("config without analog fields must load");
        assert_eq!(config.input_mode, InputMode::Digital);
        assert_eq!(config.analog.keys, default_analog_keys());
        assert_eq!(config.analog.keys.len(), 20);
        assert_eq!(config.analog.keys["0"].key_name, "KEY_1");
        assert_eq!(config.analog.keys["19"].key_name, "KEY_SPACE");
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
        let config = parse(toml_text).expect("partial analog map must load");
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
            removed_setting = 20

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
        let config = parse(toml_text).expect("analog config must parse");
        assert_eq!(config.input_mode, InputMode::Analog);
        assert_eq!(config.analog.keys.len(), 20);

        let q_key = &config.analog.keys["5"];
        assert_eq!(q_key.key_name, "KEY_Q");
        assert_eq!(q_key.actuation_point, 0x60);
        assert_eq!(q_key.release_point, 0x50);
        assert!(q_key.second_actuation_point.is_none());

        let w_key = &config.analog.keys["6"];
        assert_eq!(w_key.second_actuation_point, Some(0xC0));
        assert_eq!(w_key.second_action, Some(KeyCode::KEY_LEFTSHIFT.into()));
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
        let config = parse(toml_text).expect("minimal analog key must load");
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
        let config = parse(toml_text).expect("light-trigger analog key must load");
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
        let config = parse(toml_text).unwrap();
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
        let config = parse(toml_text).unwrap();
        assert_eq!(config.analog.keys["5"].release_point, 1);
    }

    #[test]
    fn analog_config_roundtrips_through_toml() {
        let mut config = Config::default_single();
        config.input_mode = InputMode::Analog;
        config.analog.keys.insert(
            "7".to_string(),
            AnalogKey {
                key_name: "KEY_E".into(),
                actuation_point: 0x70,
                release_point: 0x55,
                second_actuation_point: Some(0xD0),
                second_action: Some(KeyCode::KEY_LEFTCTRL.into()),
            },
        );
        let text = toml::to_string_pretty(&config).unwrap();
        let reloaded = parse(&text).unwrap();
        assert_eq!(config, reloaded);
    }
}
