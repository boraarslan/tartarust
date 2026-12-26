//! The config that runs now and the one on disk.

use std::collections::BTreeSet;

use tartarust_ipc::config::{Config, UnsavedPart};
use tartarust_ipc::{Edit, Refusal, Settings};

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
    pub fn new(config: Config) -> Self {
        SettingsStore {
            saved: config.clone(),
            live: config,
            invalid: None,
        }
    }

    pub fn live(&self) -> &Config {
        &self.live
    }

    pub fn saved(&self) -> &Config {
        &self.saved
    }

    pub fn unsaved(&self) -> BTreeSet<UnsavedPart> {
        self.live.differences(&self.saved)
    }

    /// Returns the config before the edit. A refused edit changes nothing.
    pub fn edit(&mut self, edit: Edit) -> Result<Config, Refusal> {
        self.check()?;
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
