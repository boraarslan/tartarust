//! Changes to the config. The daemon and the UI apply them with the same code, so the UI can show
//! an edit before the daemon has answered.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use tartarust_protocol::control::{ControlId, GridKey};
use tartarust_protocol::dock::MouseProduct;

use crate::config::{Config, KeyActuation};
use crate::model::{
    BindAction, Effect, Layer, MAX_MACRO_DELAY_MS, Macro, MacroStep, Profile, ThumbAxisMode,
};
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
    /// Without `overwrite` an existing profile or a macro with other steps is refused.
    ImportProfile {
        name: ProfileName,
        profile: Profile,
        macros: BTreeMap<MacroName, Macro>,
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
        control: ControlId,
        /// `None` removes the bind, so the control types its own key.
        action: Option<BindAction>,
    },
    SetActuation {
        profile: ProfileName,
        keys: BTreeMap<GridKey, KeyActuation>,
    },
    SetEffect {
        profile: ProfileName,
        effect: Effect,
    },
    SetBrightness {
        profile: ProfileName,
        brightness: u8,
    },
    /// `None` leaves the effect to the dock, which shows the one it has stored.
    SetDockEffect {
        effect: Option<Effect>,
    },
    /// `None` leaves the brightness to the dock.
    SetDockBrightness {
        brightness: Option<u8>,
    },
    /// Creates the macro or replaces its steps.
    SetMacro {
        name: MacroName,
        steps: Vec<MacroStep>,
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
    /// The device does not know the effect, or its speed or number of colours.
    BadEffect,
    /// The points of a key are not in order: release, actuation, second step.
    BadActuation {
        key: GridKey,
    },
    NothingToLaunch,
    NoDock,
    /// The dock does not remember this mouse.
    NoSuchMouse {
        mouse: MouseProduct,
    },
    DockFailed {
        detail: String,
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
                    "a macro “{name}” with other steps already exists"
                )
            }
            Refusal::DelayTooLong { macro_name } => write!(
                formatter,
                "macro “{macro_name}” has a delay of more than {MAX_MACRO_DELAY_MS} ms"
            ),
            Refusal::BadEffect => formatter.write_str(
                "the device does not know this effect, or not with this speed or these colours",
            ),
            Refusal::BadActuation { key } => write!(
                formatter,
                "{key} has to be released at less pressure than it is pressed, and its second step \
                 needs more"
            ),
            Refusal::NothingToLaunch => formatter.write_str("the command to launch is empty"),
            Refusal::NoDock => formatter.write_str("no dock is plugged in"),
            Refusal::NoSuchMouse { mouse } => {
                write!(formatter, "the dock has no mouse {mouse} paired")
            }
            Refusal::DockFailed { detail } => write!(formatter, "the dock did not do it: {detail}"),
            Refusal::SaveFailed { detail } => write!(formatter, "saving failed: {detail}"),
            Refusal::DaemonFailed => formatter.write_str("the daemon could not handle the request"),
        }
    }
}

impl std::error::Error for Refusal {}

impl Config {
    /// Changes nothing if it is refused.
    pub fn apply(&mut self, edit: Edit) -> Result<(), Refusal> {
        let mut edited = self.clone();
        edited.change(edit)?;
        edited.check()?;
        *self = edited;
        Ok(())
    }

    fn change(&mut self, edit: Edit) -> Result<(), Refusal> {
        match edit {
            Edit::CreateProfile { name } => self.add_profile(name, Profile::default())?,
            Edit::DuplicateProfile { source, new_name } => {
                let copy = Profile {
                    linked_app: None,
                    ..self.profile_mut(&source)?.clone()
                };
                self.add_profile(new_name, copy)?;
            }
            Edit::RenameProfile { name, new_name } => {
                let profile = self.profile_mut(&name)?.clone();
                self.add_profile(new_name.clone(), profile)?;
                self.tartarus.profiles.remove(&name);
                if self.tartarus.default_profile == name {
                    self.tartarus.default_profile = new_name.clone();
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
                if self.tartarus.default_profile == name {
                    return Err(Refusal::StartProfile { name });
                }
                self.tartarus.profiles.remove(&name);
                self.change_binds(
                    |action| !matches!(action, BindAction::SwitchProfile { name: target } if *target == name),
                );
            }
            Edit::ImportProfile {
                name,
                profile,
                macros,
                overwrite,
            } => self.import(name, profile, macros, overwrite)?,
            Edit::SetLinkedApp {
                profile,
                linked_app,
            } => self.profile_mut(&profile)?.linked_app = linked_app,
            Edit::SetStartProfile { profile } => self.tartarus.default_profile = profile,
            Edit::SetAutoSwitch { enabled } => self.auto_switch = enabled,
            Edit::SetThumbAxisMode { profile, mode } => {
                self.profile_mut(&profile)?.thumb_axis_mode = mode;
            }
            Edit::SetBind {
                profile,
                layer,
                control,
                action,
            } => {
                let binds = self.profile_mut(&profile)?.layer_mut(layer);
                match action {
                    Some(action) => binds.insert(control, action),
                    None => binds.remove(&control),
                };
            }
            Edit::SetActuation { profile, keys } => {
                let actuation = &mut self.profile_mut(&profile)?.actuation;
                actuation.extend(keys);
                actuation.retain(|_, settings| *settings != KeyActuation::default());
            }
            Edit::SetEffect { profile, effect } => {
                self.profile_mut(&profile)?.lighting.effect = effect;
            }
            Edit::SetBrightness {
                profile,
                brightness,
            } => self.profile_mut(&profile)?.lighting.brightness = brightness,
            Edit::SetDockEffect { effect } => self.dock.effect = effect,
            Edit::SetDockBrightness { brightness } => self.dock.brightness = brightness,
            Edit::SetMacro { name, steps } => {
                self.macros.insert(name, Macro { steps });
            }
            Edit::RenameMacro { name, new_name } => {
                let Some(definition) = self.macros.remove(&name) else {
                    return Err(Refusal::NoSuchMacro { name });
                };
                if self.macros.contains_key(&new_name) {
                    return Err(Refusal::MacroExists { name: new_name });
                }
                self.macros.insert(new_name.clone(), definition);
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
        }
        Ok(())
    }

    fn profile_mut(&mut self, name: &ProfileName) -> Result<&mut Profile, Refusal> {
        self.tartarus
            .profiles
            .get_mut(name)
            .ok_or_else(|| Refusal::NoSuchProfile { name: name.clone() })
    }

    fn add_profile(&mut self, name: ProfileName, profile: Profile) -> Result<(), Refusal> {
        if self.tartarus.profiles.contains_key(&name) {
            return Err(Refusal::ProfileExists { name });
        }
        self.tartarus.profiles.insert(name, profile);
        Ok(())
    }

    /// Calls `keep` for every bind, which may change it, and removes it if the answer is false.
    fn change_binds(&mut self, mut keep: impl FnMut(&mut BindAction) -> bool) {
        for profile in self.tartarus.profiles.values_mut() {
            for layer in [Layer::Base, Layer::Hypershift] {
                profile.layer_mut(layer).retain(|_, action| keep(action));
            }
        }
    }

    fn import(
        &mut self,
        name: ProfileName,
        mut profile: Profile,
        macros: BTreeMap<MacroName, Macro>,
        overwrite: bool,
    ) -> Result<(), Refusal> {
        if overwrite {
            self.tartarus.profiles.remove(&name);
        } else {
            let differs = |(name, definition): &(&MacroName, &Macro)| {
                let existing = self.macros.get(*name);
                existing.is_some_and(|existing| existing != *definition)
            };
            if let Some((name, _)) = macros.iter().find(differs) {
                return Err(Refusal::MacroDiffers { name: name.clone() });
            }
        }

        let mut others = self.tartarus.profiles.values();
        if others.any(|other| other.linked_app == profile.linked_app) {
            profile.linked_app = None;
        }
        self.macros.extend(macros);
        self.add_profile(name, profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KeyCode;
    use crate::config::SecondStep;

    const PLAYS_HI: ControlId = ControlId::ThumbButton;

    fn grid(index: usize) -> GridKey {
        GridKey::at(index).unwrap()
    }

    /// “default” is the start profile. Its thumb button plays “hi” and key 01 switches to “game”.
    fn config() -> Config {
        let mut config = Config::default_single();
        config.apply(create("game")).unwrap();
        config.apply(set_macro("hi", 10)).unwrap();
        let play = BindAction::Macro { name: "hi".into() };
        let switch = BindAction::SwitchProfile {
            name: "game".into(),
        };
        for (control, action) in [(PLAYS_HI, play), (ControlId::Grid(grid(0)), switch)] {
            let bind = Edit::SetBind {
                profile: "default".into(),
                layer: Layer::Hypershift,
                control,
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
            name: name.into(),
            steps: vec![MacroStep::Delay { milliseconds }],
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

        let names: Vec<_> = config.tartarus.profiles.keys().collect();
        assert_eq!(names, ["desk", "play"]);
        assert_eq!(config.tartarus.default_profile, "desk");
        assert!(config.macros.contains_key("hello") && !config.macros.contains_key("hi"));
        let binds = &config.tartarus.profiles["desk"].hypershift;
        assert_eq!(
            binds[&PLAYS_HI],
            BindAction::Macro {
                name: "hello".into()
            }
        );
        assert_eq!(
            binds[&ControlId::Grid(grid(0))],
            BindAction::SwitchProfile {
                name: "play".into()
            }
        );
    }

    #[test]
    fn binds_go_with_what_they_name() {
        let mut config = config();
        let delete_macro = Edit::DeleteMacro { name: "hi".into() };
        let delete_profile = Edit::DeleteProfile {
            name: "game".into(),
        };
        config.apply(delete_macro).unwrap();
        config.apply(delete_profile).unwrap();
        assert!(config.tartarus.profiles["default"].hypershift.is_empty());
    }

    #[test]
    fn names_and_references_are_checked() {
        assert_eq!(refusal(create("")), Refusal::EmptyName);
        assert_eq!(refusal(set_macro("", 1)), Refusal::EmptyName);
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
        let gone = Refusal::NoSuchProfile {
            name: "gone".into(),
        };
        let brightness = Edit::SetBrightness {
            profile: "gone".into(),
            brightness: 1,
        };
        assert_eq!(refusal(brightness), gone);
        let start = Edit::SetStartProfile {
            profile: "gone".into(),
        };
        assert_eq!(refusal(start), gone);
        assert_eq!(
            refusal(set_macro("long", MAX_MACRO_DELAY_MS + 1)),
            Refusal::DelayTooLong {
                macro_name: "long".into()
            }
        );
        let mut config = config();
        assert_eq!(config.apply(set_macro("long", MAX_MACRO_DELAY_MS)), Ok(()));
        let rename = Edit::RenameMacro {
            name: "hi".into(),
            new_name: "long".into(),
        };
        assert!(matches!(
            config.apply(rename),
            Err(Refusal::MacroExists { .. })
        ));
    }

    #[test]
    fn the_config_keeps_only_changed_actuation_points() {
        let deep = KeyActuation {
            actuation_point: 0x90,
            release_point: 0x80,
            second_step: Some(SecondStep {
                actuation_point: 0xC0,
                key: KeyCode::KEY_LEFTSHIFT.into(),
            }),
        };
        let set = |settings: KeyActuation, indices: &[usize]| Edit::SetActuation {
            profile: "game".into(),
            keys: indices
                .iter()
                .map(|index| (grid(*index), settings))
                .collect(),
        };
        let mut config = config();
        config.apply(set(deep, &[0, 19])).unwrap();
        config.apply(set(KeyActuation::default(), &[0, 7])).unwrap();
        let actuation = &config.tartarus.profiles["game"].actuation;
        assert_eq!(*actuation, BTreeMap::from([(grid(19), deep)]));
    }

    #[test]
    fn an_import_replaces_only_when_told_to() {
        let definition = |milliseconds| Macro {
            steps: vec![MacroStep::Delay { milliseconds }],
        };
        let import = |name: &str, milliseconds, overwrite| Edit::ImportProfile {
            name: name.into(),
            profile: Profile {
                linked_app: Some("app".into()),
                ..Profile::default()
            },
            macros: BTreeMap::from([("hi".into(), definition(milliseconds))]),
            overwrite,
        };
        assert_eq!(
            refusal(import("new", 20, false)),
            Refusal::MacroDiffers { name: "hi".into() }
        );
        assert!(matches!(
            refusal(import("game", 10, false)),
            Refusal::ProfileExists { .. }
        ));

        let mut config = config();
        config.apply(import("game", 20, true)).unwrap();
        assert_eq!(config.macros["hi"], definition(20));
        config.apply(import("game", 20, true)).unwrap();
        config.apply(import("new", 20, false)).unwrap();
        let linked_app = |name: &str| config.tartarus.profiles[name].linked_app.clone();
        assert_eq!(linked_app("game"), Some("app".into()));
        assert_eq!(linked_app("new"), None, "an app has one profile");
    }
}
