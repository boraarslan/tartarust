//! The config that runs now and the one on disk.

use std::collections::BTreeMap;

use tartarust_ipc::config::Config;
use tartarust_ipc::model::{Layer, Macro, MacroStep};
use tartarust_ipc::{Edit, Refusal, Settings};

use crate::controls::{key_name, parse_key};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidSettings {
    pub line: Option<usize>,
    pub reason: String,
}

pub struct SettingsStore {
    live: Config,
    /// Unsaved is a difference to this and not a flag, so an edit undone by hand counts as saved.
    saved: Config,
    /// The config file is broken, and `live` is a stand-in.
    pub invalid: Option<InvalidSettings>,
}

impl SettingsStore {
    /// The map keys are the names of profiles and macros, since a hand-written config may
    /// omit or mistype the inline `name`.
    pub fn new(mut config: Config) -> Self {
        for (profile_name, profile) in &mut config.profiles {
            profile.name = profile_name.clone();
        }
        for (macro_name, definition) in &mut config.macros {
            definition.name = macro_name.clone();
        }
        SettingsStore {
            saved: config.clone(),
            live: config,
            invalid: None,
        }
    }

    pub fn live(&self) -> &Config {
        &self.live
    }

    pub fn is_unsaved(&self) -> bool {
        self.live != self.saved
    }

    /// Returns the config before the edit. A refused edit changes nothing.
    pub fn edit(&mut self, edit: Edit) -> Result<Config, Refusal> {
        self.check()?;
        let edit = check_key_names(edit)?;
        let previous = self.live.clone();
        self.live.apply(edit)?;
        Ok(previous)
    }

    /// Goes back to the saved config and returns the one before.
    pub fn discard(&mut self) -> Result<Config, Refusal> {
        self.check()?;
        Ok(std::mem::replace(&mut self.live, self.saved.clone()))
    }

    pub fn to_save(&self) -> Result<Config, Refusal> {
        self.check()?;
        Ok(self.live.clone())
    }

    /// Takes what was written, because edits can arrive while a save runs.
    pub fn mark_saved(&mut self, written: Config) {
        self.saved = written;
    }

    pub fn check(&self) -> Result<(), Refusal> {
        match self.invalid {
            Some(_) => Err(Refusal::SettingsInvalid),
            None => Ok(()),
        }
    }

    pub fn state(&self) -> Settings {
        match &self.invalid {
            Some(InvalidSettings { line, reason }) => Settings::Invalid {
                line: *line,
                reason: reason.clone(),
            },
            None => Settings::Loaded(Box::new(self.live.clone())),
        }
    }
}

/// Unknown keys are refused: playback skips unknown steps, so a mistyped release would leave its key
/// down. Binds are stored under the name that a pressed key is looked up by, because evdev has aliases.
fn check_key_names(mut edit: Edit) -> Result<Edit, Refusal> {
    let canonical_name = |name: &str| match parse_key(name) {
        Some(code) => Ok(key_name(code)),
        None => Err(Refusal::UnknownKey { name: name.into() }),
    };
    let check_macro = |definition: &Macro| {
        definition.steps.iter().try_for_each(|step| match step {
            MacroStep::Press { key_name } | MacroStep::Release { key_name } => {
                canonical_name(key_name).map(drop)
            }
            MacroStep::Delay { .. } => Ok(()),
        })
    };

    match &mut edit {
        Edit::SetBind { key_name, .. } => *key_name = canonical_name(key_name)?,
        Edit::SetMacro { r#macro } => check_macro(r#macro)?,
        Edit::SetActuation { keys } => {
            for step in keys.iter().filter_map(|key| key.second_step.as_ref()) {
                canonical_name(&step.key_name)?;
            }
        }
        Edit::ImportProfile {
            profile, macros, ..
        } => {
            macros.iter().try_for_each(check_macro)?;
            for layer in [Layer::Base, Layer::Hypershift] {
                // Two spellings of one key would silently drop one of the actions.
                let mut spellings = BTreeMap::new();
                for (spelling, action) in std::mem::take(profile.layer_mut(layer)) {
                    let name = canonical_name(&spelling)?;
                    if let Some(first) = spellings.insert(name.clone(), spelling.clone()) {
                        return Err(Refusal::AmbiguousKey {
                            first,
                            second: spelling,
                        });
                    }
                    profile.layer_mut(layer).insert(name, action);
                }
            }
        }
        _ => {}
    }
    Ok(edit)
}
