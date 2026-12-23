//! What the daemon keeps in its config file. Clients get the same types.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use tartarust_protocol::lighting::MATRIX_COLUMNS;
use toml_edit::{Item, Table};

use crate::edit::Refusal;
use crate::key::OutputKey;
use crate::model::{BindAction, Effect, MAX_MACRO_DELAY_MS, Macro, MacroStep, Profile};
use crate::names::{MacroName, ProfileName};

/// Raise it when an older file would be read wrongly.
pub const CONFIG_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    #[serde(default = "enabled")]
    pub auto_switch: bool,
    #[serde(default = "enabled")]
    pub tray: bool,
    pub tartarus: TartarusConfig,
    #[serde(default, skip_serializing_if = "DockConfig::is_empty")]
    pub dock: DockConfig,
    #[serde(default)]
    pub macros: BTreeMap<MacroName, Macro>,
}

fn enabled() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TartarusConfig {
    #[serde(default)]
    pub input_mode: InputMode,
    /// The profile that is active after the daemon has started.
    pub default_profile: ProfileName,
    pub profiles: BTreeMap<ProfileName, Profile>,
}

/// The light of the Mouse Dock Pro. Without a value here, the dock shows what it has stored.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DockConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect: Option<Effect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brightness: Option<u8>,
}

impl DockConfig {
    pub fn is_empty(&self) -> bool {
        *self == DockConfig::default()
    }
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
const DEFAULT_HYSTERESIS: u8 = 0x10;

/// How deep a grid key has to be pressed. Pressures go from 0 to 255.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "WrittenActuation")]
pub struct KeyActuation {
    pub actuation_point: u8,
    /// Below `actuation_point`, or the key would chatter.
    pub release_point: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_step: Option<SecondStep>,
}

/// A deeper press holds another key in addition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecondStep {
    pub actuation_point: u8,
    pub key: OutputKey,
}

impl Default for KeyActuation {
    fn default() -> Self {
        KeyActuation {
            actuation_point: DEFAULT_ACTUATION_POINT,
            release_point: DEFAULT_RELEASE_POINT,
            second_step: None,
        }
    }
}

/// Exists because a hand-written file may leave out the release point, which then follows from the
/// actuation point next to it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenActuation {
    #[serde(default = "default_actuation_point")]
    actuation_point: u8,
    release_point: Option<u8>,
    second_step: Option<SecondStep>,
}

fn default_actuation_point() -> u8 {
    DEFAULT_ACTUATION_POINT
}

impl From<WrittenActuation> for KeyActuation {
    fn from(written: WrittenActuation) -> Self {
        let derived = written.actuation_point.saturating_sub(DEFAULT_HYSTERESIS);
        KeyActuation {
            actuation_point: written.actuation_point,
            release_point: written.release_point.unwrap_or(derived),
            second_step: written.second_step,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    Syntax { line: usize, reason: String },
    OtherVersion(Option<u32>),
    Refused(Refusal),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Syntax { line, reason } => write!(formatter, "line {line}: {reason}"),
            ConfigError::OtherVersion(None) => write!(
                formatter,
                "it has no version, so it is from an older tartarust. This one reads version \
                 {CONFIG_VERSION}"
            ),
            ConfigError::OtherVersion(Some(version)) => write!(
                formatter,
                "it has version {version}, and this tartarust reads version {CONFIG_VERSION}"
            ),
            ConfigError::Refused(refusal) => write!(formatter, "{refusal}"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    pub fn default_single() -> Self {
        let name = ProfileName::from("default");
        Config {
            version: CONFIG_VERSION,
            auto_switch: true,
            tray: true,
            tartarus: TartarusConfig {
                input_mode: InputMode::default(),
                default_profile: name.clone(),
                profiles: BTreeMap::from([(name, Profile::default())]),
            },
            dock: DockConfig::default(),
            macros: BTreeMap::new(),
        }
    }

    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        /// Read first, or a file of another version would be reported as a mistake in some line.
        #[derive(Deserialize)]
        struct Envelope {
            version: Option<u32>,
        }

        let syntax_error = |error: toml::de::Error| {
            let position = error.span().map_or(0, |span| span.start);
            ConfigError::Syntax {
                line: text[..position].matches('\n').count() + 1,
                reason: error.message().to_string(),
            }
        };
        let envelope: Envelope = toml::from_str(text).map_err(syntax_error)?;
        if envelope.version != Some(CONFIG_VERSION) {
            return Err(ConfigError::OtherVersion(envelope.version));
        }
        let config: Config = toml::from_str(text).map_err(syntax_error)?;
        config.check().map_err(ConfigError::Refused)?;
        Ok(config)
    }

    pub fn to_toml(&self) -> String {
        // Down to `[tartarus.profiles.name.base]`.
        write_toml(self, 4)
    }

    /// The one check for the file, for edits and for imports. A bind may name a macro or a profile
    /// that does not exist: it does nothing, and an import can bring the missing one later.
    pub fn check(&self) -> Result<(), Refusal> {
        let TartarusConfig {
            default_profile,
            profiles,
            ..
        } = &self.tartarus;
        if !profiles.contains_key(default_profile) {
            let name = default_profile.clone();
            return Err(Refusal::NoSuchProfile { name });
        }
        for (name, profile) in profiles {
            if name.is_empty() {
                return Err(Refusal::EmptyName);
            }
            check_profile(profile)?;
        }
        let is_dock_effect = match &self.dock.effect {
            None | Some(Effect::None | Effect::Static { .. } | Effect::Spectrum) => true,
            Some(Effect::Wave { .. }) => true,
            Some(Effect::Breathing { colors }) => colors.len() <= 2,
            Some(Effect::Reactive { .. } | Effect::Starlight { .. } | Effect::Custom { .. }) => {
                false
            }
        };
        if !is_dock_effect {
            return Err(Refusal::BadEffect);
        }

        for (name, definition) in &self.macros {
            if name.is_empty() {
                return Err(Refusal::EmptyName);
            }
            let is_too_long = |step: &MacroStep| matches!(step, MacroStep::Delay { milliseconds } if *milliseconds > MAX_MACRO_DELAY_MS);
            if definition.steps.iter().any(is_too_long) {
                let macro_name = name.clone();
                return Err(Refusal::DelayTooLong { macro_name });
            }
        }
        Ok(())
    }
}

/// Writes tables of up to `header_depth` names with a header and puts everything below them on one
/// line each, as a person would.
pub(crate) fn write_toml(value: &impl Serialize, header_depth: usize) -> String {
    let mut document = toml_edit::ser::to_document(value).expect("a checked value can be written");
    spread(document.as_table_mut(), header_depth);
    document.to_string()
}

fn spread(table: &mut Table, header_depth: usize) {
    for (_, item) in table.iter_mut() {
        if let Some(steps) = item.as_array_mut()
            && steps.iter().any(|step| step.is_inline_table())
        {
            for step in steps.iter_mut() {
                step.decor_mut().set_prefix("\n    ");
            }
            steps.set_trailing("\n");
            steps.set_trailing_comma(true);
        }
        if header_depth == 0 {
            continue;
        }

        *item = match std::mem::take(item).into_table() {
            Ok(mut inner) => {
                spread(&mut inner, header_depth - 1);
                // No header for a table that only contains others.
                inner.set_implicit(true);
                Item::Table(inner)
            }
            Err(other) => other,
        };
    }
}

fn check_profile(profile: &Profile) -> Result<(), Refusal> {
    let has_known_values = match &profile.lighting.effect {
        Effect::None | Effect::Static { .. } | Effect::Spectrum | Effect::Wave { .. } => true,
        Effect::Breathing { colors } => colors.len() <= 2,
        Effect::Reactive { speed, .. } => (1..=4).contains(speed),
        Effect::Starlight { speed, colors } => (1..=3).contains(speed) && colors.len() <= 2,
        Effect::Custom { frame } => frame.len() <= MATRIX_COLUMNS,
    };
    if !has_known_values {
        return Err(Refusal::BadEffect);
    }

    for (key, actuation) in &profile.actuation {
        let is_ordered = actuation.release_point < actuation.actuation_point
            && actuation
                .second_step
                .is_none_or(|second| actuation.actuation_point < second.actuation_point);
        if !is_ordered {
            return Err(Refusal::BadActuation { key: *key });
        }
    }

    let mut binds = profile.base.values().chain(profile.hypershift.values());
    let launches_nothing = |action: &BindAction| matches!(action, BindAction::LaunchProgram { command } if command.is_empty());
    match binds.any(launches_nothing) {
        true => Err(Refusal::NothingToLaunch),
        false => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KeyCode;
    use crate::edit::Edit;
    use crate::model::{LightingState, Rgb, ThumbAxisMode};
    use tartarust_protocol::control::{ControlId, GridKey};

    /// Everything that a file can hold.
    fn full_config() -> Config {
        let key = |code: KeyCode| BindAction::Key {
            keys: vec![code.into()],
        };
        let launch = BindAction::LaunchProgram {
            command: vec!["firefox".into(), "two words".into()],
        };
        let hard_key = KeyActuation {
            actuation_point: 149,
            release_point: 142,
            second_step: Some(SecondStep {
                actuation_point: 200,
                key: KeyCode::KEY_LEFTSHIFT.into(),
            }),
        };
        let profile = Profile {
            linked_app: Some("game".into()),
            thumb_axis_mode: ThumbAxisMode::Four,
            lighting: LightingState {
                effect: Effect::Static {
                    color: Rgb::new(1, 2, 3),
                },
                brightness: 9,
            },
            base: BTreeMap::from([(ControlId::ThumbButton, BindAction::Hypershift)]),
            hypershift: ControlId::all()
                .map(|control| (control, key(KeyCode::KEY_F1)))
                .chain([(ControlId::ThumbButton, launch)])
                .collect(),
            actuation: BTreeMap::from([(GridKey::at(0).unwrap(), hard_key)]),
        };

        let mut config = Config::default_single();
        config.dock = DockConfig {
            effect: Some(Effect::Spectrum),
            brightness: Some(0),
        };
        config.tartarus.input_mode = InputMode::Analog;
        config
            .tartarus
            .profiles
            .insert("My game 2.0".into(), profile);
        let steps = vec![
            MacroStep::Press {
                key: KeyCode::KEY_H.into(),
            },
            MacroStep::Delay { milliseconds: 5 },
        ];
        config.macros.insert("hi".into(), Macro { steps });
        config
    }

    #[test]
    fn a_written_file_reads_back_the_same() {
        for config in [Config::default_single(), full_config()] {
            let text = config.to_toml();
            assert_eq!(Config::from_toml(&text), Ok(config), "{text}");
        }
    }

    #[test]
    fn a_written_file_has_one_line_per_key() {
        let text = full_config().to_toml();
        let expected = [
            "[tartarus.profiles.\"My game 2.0\".actuation]",
            "key-01 = { actuation_point = 149, release_point = 142, second_step = \
             { actuation_point = 200, key = \"KEY_LEFTSHIFT\" } }",
            "effect = { effect = \"static\", color = { r = 1, g = 2, b = 3 } }",
            "thumb-button = { type = \"hypershift\" }",
            "[dock]",
            "[macros.hi]",
            "    { step = \"delay\", ms = 5 },",
        ];
        for line in expected {
            assert!(
                text.lines().any(|written| written == line),
                "{line}\n{text}"
            );
        }
    }

    #[test]
    fn a_short_file_gets_the_defaults() {
        let text = r#"
version = 2
[tartarus]
default_profile = "default"
[tartarus.profiles.default.actuation]
key-01 = { actuation_point = 0x40 }
key-02 = { second_step = { actuation_point = 0xC0, key = "KEY_LEFTSHIFT" } }
"#;
        let config = Config::from_toml(text).unwrap();
        assert!(config.auto_switch && config.tray);
        assert_eq!(config.tartarus.input_mode, InputMode::Digital);
        let profile = &config.tartarus.profiles["default"];
        assert_eq!(profile.lighting, LightingState::default());

        let actuation = |index| profile.actuation[&GridKey::at(index).unwrap()];
        assert_eq!(actuation(0).release_point, 0x30);
        assert_eq!(actuation(1).actuation_point, DEFAULT_ACTUATION_POINT);
        assert_eq!(actuation(1).release_point, DEFAULT_RELEASE_POINT);
    }

    #[test]
    fn a_mistake_is_reported_with_its_line() {
        let with = |line: &str| {
            format!(
                "version = 2\n[tartarus]\ndefault_profile = \"default\"\n\
                 [tartarus.profiles.default.base]\n{line}\n"
            )
        };
        let mistakes = [
            ("key-01 = ", "a value is missing"),
            ("key-21 = { type = \"disable\" }", "no such control"),
            (
                "key-01 = { type = \"key\", keys = [\"KEY_TPYO\"] }",
                "no such key",
            ),
            ("key-01 = { type = \"key\", keyz = [] }", "no such field"),
            ("[tartarus.profiles.default.ligthing]", "no such table"),
        ];
        for (line, what) in mistakes {
            let result = Config::from_toml(&with(line));
            assert!(
                matches!(result, Err(ConfigError::Syntax { line: 5, .. })),
                "{what}: {result:?}"
            );
        }
    }

    #[test]
    fn a_file_of_another_version_is_not_read() {
        let old = "default_profile = \"default\"\n[profiles.default.base]\nKEY_1 = 1\n";
        assert_eq!(Config::from_toml(old), Err(ConfigError::OtherVersion(None)));
        assert_eq!(
            Config::from_toml("version = 3\nfuture = true\n"),
            Err(ConfigError::OtherVersion(Some(3)))
        );
    }

    /// The same bad value arrives in a file, in an edit and in an import.
    #[test]
    fn a_bad_value_gets_the_same_refusal_everywhere() {
        let key = GridKey::at(4).unwrap();
        let inverted = KeyActuation {
            actuation_point: 0x40,
            release_point: 0x40,
            second_step: None,
        };
        let keys = BTreeMap::from([(key, inverted)]);
        let bad_profile = Profile {
            actuation: keys.clone(),
            ..Profile::default()
        };
        let expected = Refusal::BadActuation { key };

        let mut file = Config::default_single();
        file.tartarus
            .profiles
            .insert("default".into(), bad_profile.clone());
        assert_eq!(
            Config::from_toml(&file.to_toml()),
            Err(ConfigError::Refused(expected.clone()))
        );

        let edit = Edit::SetActuation {
            profile: "default".into(),
            keys,
        };
        let import = Edit::ImportProfile {
            name: "new".into(),
            profile: bad_profile,
            macros: BTreeMap::new(),
            overwrite: false,
        };
        for edit in [edit, import] {
            let mut config = Config::default_single();
            assert_eq!(config.apply(edit), Err(expected.clone()));
            assert_eq!(config, Config::default_single(), "nothing has changed");
        }
    }

    #[test]
    fn values_that_the_keypad_does_not_know_are_refused() {
        let color = Rgb::new(1, 2, 3);
        let effects = [
            Effect::Reactive { speed: 5, color },
            Effect::Starlight {
                speed: 0,
                colors: vec![],
            },
            Effect::Breathing {
                colors: vec![color; 3],
            },
            Effect::Custom {
                frame: vec![color; MATRIX_COLUMNS + 1],
            },
        ];
        for effect in effects {
            let mut config = Config::default_single();
            let edit = Edit::SetEffect {
                profile: "default".into(),
                effect,
            };
            assert_eq!(config.apply(edit), Err(Refusal::BadEffect));
        }
    }

    #[test]
    fn the_dock_knows_fewer_effects() {
        let set = |effect| {
            let mut config = Config::default_single();
            let edit = Edit::SetDockEffect { effect };
            config.apply(edit).map(|()| config.dock.is_empty())
        };
        let color = Rgb::new(1, 2, 3);
        assert_eq!(set(Some(Effect::Static { color })), Ok(false));
        assert_eq!(set(None), Ok(true));
        let reactive = Effect::Reactive { speed: 2, color };
        assert_eq!(set(Some(reactive)), Err(Refusal::BadEffect));
    }
}
