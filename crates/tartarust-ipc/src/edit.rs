//! Changes to the config. The daemon and the UI apply them with the same code, so the UI can show an edit
//! before the daemon has answered.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::key::OutputKey;
use crate::model::{BindAction, Effect, Layer, MAX_MACRO_DELAY_MS, Macro, Profile, ThumbAxisMode};
use crate::names::{MacroName, ProfileName, WindowClass};

/// Applies live, but is only on disk after a save.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "edit", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    CreateProfile {
        name: ProfileName,
    },
    /// The app link is not copied: two profiles linked to one app would make auto-switch ambiguous.
    DuplicateProfile {
        source: ProfileName,
        new_name: ProfileName,
    },
    /// Binds that switch to the profile follow the new name.
    RenameProfile {
        name: ProfileName,
        new_name: ProfileName,
    },
    /// Also removes the binds that switch to it. The active profile and the one for the start stay.
    DeleteProfile {
        name: ProfileName,
    },
    /// Atomic. Without `overwrite` an existing profile or a macro with other steps is refused.
    ImportProfile {
        profile: Profile,
        macros: Vec<Macro>,
        overwrite: bool,
    },
    SetLinkedApp {
        profile: ProfileName,
        linked_app: Option<WindowClass>,
    },
    /// The profile that is active after the daemon has started.
    SetStartProfile {
        profile: ProfileName,
    },
    SetAutoSwitch {
        enabled: bool,
    },
    SetThumbAxisMode {
        profile: ProfileName,
        mode: ThumbAxisMode,
    },
    SetBind {
        profile: ProfileName,
        layer: Layer,
        #[serde(rename = "key")]
        key_name: String,
        /// `None` removes the bind, so the key passes through.
        action: Option<BindAction>,
    },
    SetEffect {
        profile: ProfileName,
        effect: Effect,
    },
    SetBrightness {
        profile: ProfileName,
        brightness: u8,
    },
    /// Creates the macro or replaces its steps.
    SetMacro {
        r#macro: Macro,
    },
    /// Binds that play the macro follow the new name.
    RenameMacro {
        name: MacroName,
        new_name: MacroName,
    },
    /// Also removes the binds that play it.
    DeleteMacro {
        name: MacroName,
    },
    /// All keys or none.
    SetActuation {
        keys: Vec<Actuation>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Actuation {
    /// The position in the pressure report.
    pub index: u8,
    pub actuation_point: u8,
    /// Keep below `actuation_point` for hysteresis.
    pub release_point: u8,
    pub second_step: Option<SecondStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecondStep {
    pub actuation_point: u8,
    /// Not an action: whatever is bound to that key runs.
    pub key: OutputKey,
}

/// Why the daemon did not do what it was asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Refusal {
    Malformed {
        detail: String,
    },
    SettingsInvalid,
    EmptyName,
    NoSuchProfile {
        name: ProfileName,
    },
    ProfileExists {
        name: ProfileName,
    },
    ActiveProfile {
        name: ProfileName,
    },
    StartProfile {
        name: ProfileName,
    },
    NoSuchMacro {
        name: MacroName,
    },
    MacroExists {
        name: MacroName,
    },
    MacroDiffers {
        name: MacroName,
    },
    DelayTooLong {
        macro_name: MacroName,
    },
    UnknownKey {
        name: String,
    },
    /// Two spellings of one key.
    AmbiguousKey {
        first: String,
        second: String,
    },
    NoSuchActuator {
        index: u8,
    },
    SaveFailed {
        detail: String,
    },
    DaemonFailed,
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Malformed { detail } => write!(formatter, "malformed request: {detail}"),
            Refusal::SettingsInvalid => formatter.write_str(
                "the config file is broken, and nothing is changed until it is repaired",
            ),
            Refusal::EmptyName => formatter.write_str("the name is empty"),
            Refusal::NoSuchProfile { name } => write!(formatter, "there is no profile “{name}”"),
            Refusal::ProfileExists { name } => {
                write!(formatter, "a profile “{name}” already exists")
            }
            Refusal::ActiveProfile { name } => write!(formatter, "“{name}” is the active profile"),
            Refusal::StartProfile { name } => {
                write!(formatter, "“{name}” is the profile for the start")
            }
            Refusal::NoSuchMacro { name } => write!(formatter, "there is no macro “{name}”"),
            Refusal::MacroExists { name } => write!(formatter, "a macro “{name}” already exists"),
            Refusal::MacroDiffers { name } => {
                write!(
                    formatter,
                    "there are two macros “{name}” with different steps"
                )
            }
            Refusal::DelayTooLong { macro_name } => write!(
                formatter,
                "macro “{macro_name}” has a delay of more than {MAX_MACRO_DELAY_MS} ms"
            ),
            Refusal::UnknownKey { name } => write!(formatter, "there is no key “{name}”"),
            Refusal::AmbiguousKey { first, second } => {
                write!(formatter, "“{first}” and “{second}” are the same key")
            }
            Refusal::NoSuchActuator { index } => {
                write!(formatter, "no key has the pressure byte {index}")
            }
            Refusal::SaveFailed { detail } => write!(formatter, "saving failed: {detail}"),
            Refusal::DaemonFailed => formatter.write_str("the daemon could not handle the request"),
        }
    }
}

impl std::error::Error for Refusal {}

impl Config {
    /// Changes nothing if it is refused. Key names are not checked here; the daemon does that.
    pub fn apply(&mut self, edit: Edit) -> Result<(), Refusal> {
        match edit {
            Edit::CreateProfile { name } => {
                self.check_new_profile(&name)?;
                self.profiles.insert(name.clone(), Profile::new(name));
            }
            Edit::DuplicateProfile { source, new_name } => {
                self.check_new_profile(&new_name)?;
                let mut copy = self.profile_mut(&source)?.clone();
                copy.name = new_name.clone();
                copy.linked_app = None;
                self.profiles.insert(new_name, copy);
            }
            Edit::RenameProfile { name, new_name } => {
                self.profile_mut(&name)?;
                self.check_new_profile(&new_name)?;
                let mut profile = self.profiles.remove(&name).expect("checked above");
                profile.name = new_name.clone();
                self.profiles.insert(new_name.clone(), profile);
                if self.default_profile == name {
                    self.default_profile = new_name.clone();
                }
                self.change_binds(|action| match action {
                    BindAction::SwitchProfile { name: target } if *target == name => {
                        *target = new_name.clone();
                        true
                    }
                    _ => true,
                });
            }
            Edit::DeleteProfile { name } => {
                self.profile_mut(&name)?;
                if self.default_profile == name {
                    return Err(Refusal::StartProfile { name });
                }
                self.profiles.remove(&name);
                self.change_binds(
                    |action| !matches!(action, BindAction::SwitchProfile { name: target } if *target == name),
                );
            }
            Edit::ImportProfile {
                profile,
                macros,
                overwrite,
            } => self.import(profile, macros, overwrite)?,
            Edit::SetLinkedApp {
                profile,
                linked_app,
            } => self.profile_mut(&profile)?.linked_app = linked_app,
            Edit::SetStartProfile { profile } => {
                self.profile_mut(&profile)?;
                self.default_profile = profile;
            }
            Edit::SetAutoSwitch { enabled } => self.auto_switch = enabled,
            Edit::SetThumbAxisMode { profile, mode } => {
                self.profile_mut(&profile)?.thumb_axis_mode = mode;
            }
            Edit::SetBind {
                profile,
                layer,
                key_name,
                action,
            } => {
                let binds = self.profile_mut(&profile)?.layer_mut(layer);
                match action {
                    Some(action) => binds.insert(key_name, action),
                    None => binds.remove(&key_name),
                };
            }
            Edit::SetEffect { profile, effect } => {
                self.profile_mut(&profile)?.lighting.effect = effect;
            }
            Edit::SetBrightness {
                profile,
                brightness,
            } => self.profile_mut(&profile)?.lighting.brightness = brightness,
            Edit::SetMacro { r#macro } => {
                r#macro.validate()?;
                self.macros.insert(r#macro.name.clone(), r#macro);
            }
            Edit::RenameMacro { name, new_name } => {
                if new_name.is_empty() {
                    return Err(Refusal::EmptyName);
                }
                if self.macros.contains_key(&new_name) {
                    return Err(Refusal::MacroExists { name: new_name });
                }
                let Some(mut renamed) = self.macros.remove(&name) else {
                    return Err(Refusal::NoSuchMacro { name });
                };
                renamed.name = new_name.clone();
                self.macros.insert(new_name.clone(), renamed);
                self.change_binds(|action| match action {
                    BindAction::Macro { name: target } if *target == name => {
                        *target = new_name.clone();
                        true
                    }
                    _ => true,
                });
            }
            Edit::DeleteMacro { name } => {
                if self.macros.remove(&name).is_none() {
                    return Err(Refusal::NoSuchMacro { name });
                }
                self.change_binds(
                    |action| !matches!(action, BindAction::Macro { name: target } if *target == name),
                );
            }
            Edit::SetActuation { keys } => {
                let unknown = keys
                    .iter()
                    .find(|key| !self.analog.keys.contains_key(&key.index.to_string()));
                if let Some(Actuation { index, .. }) = unknown {
                    return Err(Refusal::NoSuchActuator { index: *index });
                }
                for key in keys {
                    let settings = self.analog.keys.get_mut(&key.index.to_string());
                    let settings = settings.expect("checked above");
                    settings.actuation_point = key.actuation_point;
                    settings.release_point = key.release_point;
                    (settings.second_actuation_point, settings.second_action) = key
                        .second_step
                        .map(|step| (step.actuation_point, step.key))
                        .unzip();
                }
            }
        }
        Ok(())
    }

    fn profile_mut(&mut self, name: &ProfileName) -> Result<&mut Profile, Refusal> {
        self.profiles
            .get_mut(name)
            .ok_or_else(|| Refusal::NoSuchProfile { name: name.clone() })
    }

    fn check_new_profile(&self, name: &ProfileName) -> Result<(), Refusal> {
        if name.is_empty() {
            return Err(Refusal::EmptyName);
        }
        if self.profiles.contains_key(name) {
            return Err(Refusal::ProfileExists { name: name.clone() });
        }
        Ok(())
    }

    /// Calls `keep` for every bind, which may change it, and removes it if the answer is false.
    fn change_binds(&mut self, mut keep: impl FnMut(&mut BindAction) -> bool) {
        for profile in self.profiles.values_mut() {
            for layer in [Layer::Base, Layer::Hypershift] {
                profile.layer_mut(layer).retain(|_, action| keep(action));
            }
        }
    }

    fn import(
        &mut self,
        mut profile: Profile,
        macros: Vec<Macro>,
        overwrite: bool,
    ) -> Result<(), Refusal> {
        if profile.name.is_empty() {
            return Err(Refusal::EmptyName);
        }
        if !overwrite {
            self.check_new_profile(&profile.name)?;
        }

        let mut imported: BTreeMap<MacroName, Macro> = BTreeMap::new();
        for bundled in macros {
            bundled.validate()?;
            // Within one bundle this is refused even with `overwrite`, which would keep only the last.
            let is_conflict = |existing: &Macro| *existing != bundled;
            if imported.get(&bundled.name).is_some_and(is_conflict)
                || (!overwrite && self.macros.get(&bundled.name).is_some_and(is_conflict))
            {
                return Err(Refusal::MacroDiffers { name: bundled.name });
            }
            imported.insert(bundled.name.clone(), bundled);
        }

        let is_linked_elsewhere = self.profiles.values().any(|other| {
            other.name != profile.name
                && other.linked_app.is_some()
                && other.linked_app == profile.linked_app
        });
        if is_linked_elsewhere {
            profile.linked_app = None;
        }
        self.macros.append(&mut imported);
        self.profiles.insert(profile.name.clone(), profile);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MacroStep;
    use evdev::KeyCode;

    /// “default” is the start profile. KEY_1 plays “hi” and KEY_2 switches to “game”.
    fn config() -> Config {
        let mut config = Config::default_single();
        config.apply(create("game")).unwrap();
        config.apply(set_macro("hi", 10)).unwrap();
        for (key_name, action) in [
            ("KEY_1", BindAction::Macro { name: "hi".into() }),
            (
                "KEY_2",
                BindAction::SwitchProfile {
                    name: "game".into(),
                },
            ),
        ] {
            let bind = Edit::SetBind {
                profile: "default".into(),
                layer: Layer::Hypershift,
                key_name: key_name.into(),
                action: Some(action),
            };
            config.apply(bind).unwrap();
        }
        config
    }

    fn create(name: &str) -> Edit {
        Edit::CreateProfile { name: name.into() }
    }

    fn set_macro(name: &str, milliseconds: u64) -> Edit {
        Edit::SetMacro {
            r#macro: Macro {
                name: name.into(),
                steps: vec![MacroStep::Delay { milliseconds }],
            },
        }
    }

    fn refusal(edit: Edit) -> Refusal {
        let mut config = config();
        let before = config.clone();
        let refusal = config.apply(edit).expect_err("must be refused");
        assert_eq!(config, before, "a refused edit changes nothing");
        refusal
    }

    #[test]
    fn a_new_name_is_followed_everywhere() {
        let mut config = config();
        let rename_macro = Edit::RenameMacro {
            name: "hi".into(),
            new_name: "hello".into(),
        };
        config.apply(rename_macro).unwrap();
        for (name, new_name) in [("game", "play"), ("default", "desk")] {
            let rename = Edit::RenameProfile {
                name: name.into(),
                new_name: new_name.into(),
            };
            config.apply(rename).unwrap();
        }

        let binds = &config.profiles["desk"].hypershift;
        assert_eq!(config.default_profile, "desk");
        assert_eq!(config.profiles["desk"].name, "desk");
        assert_eq!(config.macros["hello"].name, "hello");
        assert_eq!(
            binds["KEY_1"],
            BindAction::Macro {
                name: "hello".into()
            }
        );
        assert_eq!(
            binds["KEY_2"],
            BindAction::SwitchProfile {
                name: "play".into()
            }
        );
    }

    #[test]
    fn binds_go_with_what_they_name() {
        let mut config = config();
        config
            .apply(Edit::DeleteMacro { name: "hi".into() })
            .unwrap();
        config
            .apply(Edit::DeleteProfile {
                name: "game".into(),
            })
            .unwrap();
        assert!(config.profiles["default"].hypershift.is_empty());
    }

    #[test]
    fn names_and_references_are_checked() {
        assert_eq!(refusal(create("")), Refusal::EmptyName);
        assert_eq!(
            refusal(create("game")),
            Refusal::ProfileExists {
                name: "game".into()
            }
        );
        assert_eq!(
            refusal(Edit::DeleteProfile {
                name: "default".into()
            }),
            Refusal::StartProfile {
                name: "default".into()
            }
        );
        assert_eq!(
            refusal(Edit::SetBrightness {
                profile: "gone".into(),
                brightness: 1
            }),
            Refusal::NoSuchProfile {
                name: "gone".into()
            }
        );
        assert_eq!(
            refusal(Edit::RenameMacro {
                name: "hi".into(),
                new_name: "hi".into()
            }),
            Refusal::MacroExists { name: "hi".into() }
        );
        assert_eq!(
            refusal(set_macro("long", MAX_MACRO_DELAY_MS + 1)),
            Refusal::DelayTooLong {
                macro_name: "long".into()
            }
        );
    }

    #[test]
    fn actuation_changes_all_keys_or_none() {
        let key = |index| Actuation {
            index,
            actuation_point: 0x40,
            release_point: 0x30,
            second_step: Some(SecondStep {
                actuation_point: 0xC0,
                key: KeyCode::KEY_LEFTSHIFT.into(),
            }),
        };
        let keys = vec![key(0), key(99)];
        assert_eq!(
            refusal(Edit::SetActuation { keys }),
            Refusal::NoSuchActuator { index: 99 }
        );

        let mut config = config();
        let keys = vec![key(0), key(19)];
        config.apply(Edit::SetActuation { keys }).unwrap();
        for index in ["0", "19"] {
            let settings = &config.analog.keys[index];
            assert_eq!(settings.actuation_point, 0x40);
            assert_eq!(settings.second_actuation_point, Some(0xC0));
            assert_eq!(settings.second_action, Some(KeyCode::KEY_LEFTSHIFT.into()));
        }
    }

    #[test]
    fn an_import_replaces_only_when_told_to() {
        let bundled = |milliseconds| Macro {
            name: "hi".into(),
            steps: vec![MacroStep::Delay { milliseconds }],
        };
        let import = |name: &str, macros: Vec<Macro>, overwrite| Edit::ImportProfile {
            profile: Profile {
                linked_app: Some("app".into()),
                ..Profile::new(name)
            },
            macros,
            overwrite,
        };
        let differs = Refusal::MacroDiffers { name: "hi".into() };
        assert_eq!(refusal(import("new", vec![bundled(20)], false)), differs);
        assert_eq!(
            refusal(import("new", vec![bundled(10), bundled(20)], true)),
            differs
        );
        assert!(matches!(
            refusal(import("game", vec![], false)),
            Refusal::ProfileExists { .. }
        ));

        let mut config = config();
        config
            .apply(import("game", vec![bundled(20)], true))
            .unwrap();
        assert_eq!(config.macros["hi"], bundled(20));
        config.apply(import("new", vec![], false)).unwrap();
        assert_eq!(config.profiles["game"].linked_app, Some("app".into()));
        assert_eq!(
            config.profiles["new"].linked_app, None,
            "an app has one profile"
        );
    }
}
