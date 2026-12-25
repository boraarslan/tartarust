//! The config file, and the edits that are not in it yet.

use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use tartarust_ipc::config::{Config, ConfigError};
use tartarust_ipc::{Problem, StoredSetting};

use crate::settings::InvalidSettings;

pub struct ConfigFile {
    path: PathBuf,
    /// What the daemon last read or wrote. Any other content was put there by someone else.
    known_text: Option<String>,
    /// `None` if the file is broken.
    saved: Option<Config>,
    /// A save writes none, so they would be lost.
    has_comments: bool,
    /// The foreign text for which a save was refused.
    refused_text: Option<Vec<u8>>,
    /// The unsaved edits that are on disk.
    kept_edits: Option<UnsavedEdits>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnsavedEdits {
    pub live: Config,
    /// For the mouse to store at the next save.
    pub waiting: Vec<StoredSetting>,
}

/// What is on disk of them. A config file with other settings than `based_on` was changed since.
#[derive(Serialize, Deserialize)]
struct EditsFile {
    #[serde(flatten)]
    edits: UnsavedEdits,
    based_on: Config,
}

impl ConfigFile {
    /// Without a file there is the default config.
    pub fn open(path: PathBuf) -> (Self, Result<Config, InvalidSettings>) {
        let text = match fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => {
                let reason = format!("reading {}: {error}", path.display());
                let file = ConfigFile::new(path, None, None);
                return (file, Err(InvalidSettings { line: None, reason }));
            }
        };
        let config = match &text {
            Some(text) => Config::from_toml(text).map_err(|error| match error {
                ConfigError::Syntax { line, reason } => InvalidSettings {
                    line: Some(line),
                    reason,
                },
                other => InvalidSettings {
                    line: None,
                    reason: other.to_string(),
                },
            }),
            None => Ok(Config::default_single()),
        };
        let file = ConfigFile::new(path, text, config.as_ref().ok().cloned());
        (file, config)
    }

    fn new(path: PathBuf, known_text: Option<String>, saved: Option<Config>) -> Self {
        let count_signs = |text: &str| text.matches('#').count();
        // The sign can also be part of a command.
        let has_comments = match (&known_text, &saved) {
            (Some(text), Some(config)) => count_signs(text) > count_signs(&config.to_toml()),
            _ => false,
        };
        ConfigFile {
            path,
            known_text,
            saved,
            has_comments,
            refused_text: None,
            kept_edits: None,
        }
    }

    fn edits_path(&self) -> PathBuf {
        self.path.with_extension("toml.unsaved")
    }

    /// Brings back what an earlier daemon had not saved. Only the daemon that has the lock may do this.
    /// If the config file was changed since, it counts, and the edits go into a copy.
    pub fn restore_edits(&self) -> (Option<UnsavedEdits>, Option<Problem>) {
        let Some(saved) = &self.saved else {
            return (None, None);
        };
        let path = self.edits_path();
        let read = match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|error| error.to_string()),
            Err(error) if error.kind() == ErrorKind::NotFound => return (None, None),
            Err(error) => Err(error.to_string()),
        };
        let EditsFile {
            mut edits,
            based_on,
        } = match read {
            Ok(file) => file,
            Err(reason) => {
                tracing::warn!(path = %path.display(), %reason, "cannot read the unsaved edits");
                return (None, None);
            }
        };
        if let Err(reason) = edits.live.check() {
            tracing::warn!(path = %path.display(), %reason, "the unsaved edits are broken");
            return (None, None);
        }

        let mut problem = None;
        if based_on != *saved {
            let edited = std::mem::replace(&mut edits.live, saved.clone());
            if edited != based_on && edited != *saved {
                match self.write_copy(edited.to_toml().as_bytes()) {
                    Ok(copy) => {
                        let copy = copy.display().to_string();
                        problem = Some(Problem::EditsSetAside { copy });
                    }
                    Err(error) => tracing::error!(%error, "cannot keep the unsaved edits"),
                }
            }
        }
        (Some(edits), problem)
    }

    /// Without edits the file goes.
    pub fn keep_edits(&mut self, edits: Option<UnsavedEdits>) -> io::Result<()> {
        let path = self.edits_path();
        match (&edits, &self.saved) {
            (Some(new), Some(based_on)) if edits != self.kept_edits => {
                let file = EditsFile {
                    edits: new.clone(),
                    based_on: based_on.clone(),
                };
                write_durably(&path, &serde_json::to_string(&file)?)?;
            }
            (None, Some(_)) => match fs::remove_file(&path) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
                _ => {}
            },
            _ => {}
        }
        self.kept_edits = edits;
        Ok(())
    }

    /// `None` without a file.
    fn read_current(&self) -> io::Result<Option<Vec<u8>>> {
        match fs::read(&self.path) {
            Ok(current) => Ok(Some(current)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn is_known(&self, text: &[u8]) -> bool {
        self.known_text.as_ref().map(String::as_bytes) == Some(text)
    }

    pub fn is_edited_by_hand(&self) -> bool {
        let current = self.read_current().ok().flatten();
        current.is_some_and(|current| !self.is_known(&current))
    }

    /// Refused once for each text that the user has written into the file since the daemon read it.
    pub fn save(&mut self, config: &Config) -> Result<(), String> {
        let current = self
            .read_current()
            .map_err(|error| format!("reading {}: {error}", self.path.display()))?;
        if let Some(current) = current {
            let is_foreign = !self.is_known(&current);
            if is_foreign && self.refused_text.as_ref() != Some(&current) {
                self.refused_text = Some(current);
                return Err(
                    "the config file was changed by hand. Save again to replace it and to keep a copy"
                        .into(),
                );
            }
            if is_foreign || self.has_comments {
                self.write_copy(&current).map_err(|error| {
                    format!("keeping a copy of {}: {error}", self.path.display())
                })?;
            }
        }

        let text = config.to_toml();
        write_durably(&self.path, &text)
            .map_err(|error| format!("writing {}: {error}", self.path.display()))?;
        self.known_text = Some(text);
        self.saved = Some(config.clone());
        self.has_comments = false;
        self.refused_text = None;
        Ok(())
    }

    /// Puts the text into a new file beside the config file.
    fn write_copy(&self, text: &[u8]) -> io::Result<PathBuf> {
        let mut name = self.path.clone().into_os_string();
        name.push(format!(
            ".{}",
            humantime::format_rfc3339_seconds(SystemTime::now())
        ));
        let copy = PathBuf::from(name);
        fs::write(&copy, text)?;
        tracing::warn!(copy = %copy.display(), "this copy keeps settings that the config file does not have");
        Ok(copy)
    }
}

/// The temporary file is synced before the rename, or a power loss could leave an empty config.
fn write_durably(path: &Path, text: &str) -> io::Result<()> {
    let directory = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(directory)?;
    let mut temporary_path = path.as_os_str().to_owned();
    temporary_path.push(".tmp");
    let mut file = fs::File::create(&temporary_path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&temporary_path, path)?;
    // Makes the rename itself durable.
    fs::File::open(directory)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tartarust_ipc::{BindAction, ControlId};

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new(test_name: &str) -> Self {
            let name = format!("tartarust-config-{}-{test_name}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn config_path(&self) -> PathBuf {
            self.0.join("config.toml")
        }

        /// What is in the copies that saves have made.
        fn copies(&self) -> Vec<String> {
            let is_copy = |name: &str| name.starts_with("config.toml.2");
            fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap())
                .filter(|entry| is_copy(entry.file_name().to_str().unwrap()))
                .map(|entry| fs::read_to_string(entry.path()).unwrap())
                .collect()
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_saved_config_is_read_again() {
        let directory = TestDirectory::new("roundtrip");
        let (mut file, config) = ConfigFile::open(directory.config_path());
        let mut config = config.unwrap();
        assert_eq!(config, Config::default_single(), "there is no file yet");

        config.auto_switch = false;
        file.save(&config).unwrap();
        file.save(&config).unwrap();
        let (_, saved) = ConfigFile::open(directory.config_path());
        assert_eq!(saved, Ok(config));
        assert!(directory.copies().is_empty());
    }

    #[test]
    fn a_save_keeps_what_was_written_by_hand() {
        let directory = TestDirectory::new("copy");
        let (mut file, config) = ConfigFile::open(directory.config_path());
        let config = config.unwrap();
        file.save(&config).unwrap();
        assert!(directory.copies().is_empty());

        let by_hand = "# my notes\nversion = 2\n";
        fs::write(directory.config_path(), by_hand).unwrap();
        assert!(file.is_edited_by_hand());
        assert!(file.save(&config).is_err(), "the first save only warns");
        assert!(directory.copies().is_empty());
        file.save(&config).unwrap();
        assert_eq!(directory.copies(), [by_hand]);
        assert!(!file.is_edited_by_hand());
        file.save(&config).unwrap();
        assert_eq!(directory.copies().len(), 1, "only the foreign text");
    }

    #[test]
    fn a_file_with_comments_is_copied_before_the_first_save() {
        let directory = TestDirectory::new("comments");
        let with_command = |comment: &str| {
            let mut config = Config::default_single();
            let profile = config.tartarus.profiles.values_mut().next().unwrap();
            let command = vec!["notify-send".into(), "#1".into()];
            let launch = BindAction::LaunchProgram { command };
            profile.base.insert(ControlId::ThumbButton, launch);
            format!("{comment}{}", config.to_toml())
        };
        for (comment, copy_count) in [("", 0), ("# mine\n", 1)] {
            fs::write(directory.config_path(), with_command(comment)).unwrap();
            let (mut file, config) = ConfigFile::open(directory.config_path());
            let config = config.unwrap();
            file.save(&config).unwrap();
            file.save(&config).unwrap();
            assert_eq!(directory.copies().len(), copy_count, "{comment:?}");
        }
    }

    /// Edits the config and ends without a save. Returns the edits.
    fn leave_edits(directory: &TestDirectory) -> UnsavedEdits {
        let (mut file, config) = ConfigFile::open(directory.config_path());
        let mut live = config.unwrap();
        live.auto_switch = !live.auto_switch;
        let edits = UnsavedEdits {
            live,
            waiting: vec![StoredSetting::SleepAfter { seconds: 60 }],
        };
        file.keep_edits(Some(edits.clone())).unwrap();
        edits
    }

    #[test]
    fn unsaved_edits_come_back_until_they_are_saved() {
        let directory = TestDirectory::new("unsaved");
        let edits = leave_edits(&directory);
        for _ in 0..2 {
            let (file, _) = ConfigFile::open(directory.config_path());
            assert_eq!(file.restore_edits(), (Some(edits.clone()), None));
        }

        let (mut file, _) = ConfigFile::open(directory.config_path());
        file.save(&edits.live).unwrap();
        file.keep_edits(None).unwrap();
        let (file, config) = ConfigFile::open(directory.config_path());
        assert_eq!(config, Ok(edits.live));
        assert_eq!(file.restore_edits(), (None, None));
        assert!(directory.copies().is_empty());
    }

    #[test]
    fn a_config_that_was_changed_since_wins_over_unsaved_edits() {
        let directory = TestDirectory::new("changed");
        let edits = leave_edits(&directory);
        let mut by_hand = Config::default_single();
        by_hand.tray = false;
        fs::write(directory.config_path(), by_hand.to_toml()).unwrap();

        let (file, _) = ConfigFile::open(directory.config_path());
        let (restored, problem) = file.restore_edits();
        let restored = restored.unwrap();
        assert_eq!(restored.live, by_hand);
        assert_eq!(
            restored.waiting, edits.waiting,
            "the mouse can still take them"
        );
        let Some(Problem::EditsSetAside { copy }) = problem else {
            panic!("{problem:?}");
        };
        let (_, set_aside) = ConfigFile::open(copy.into());
        assert_eq!(set_aside, Ok(edits.live));
    }

    /// A crash right after the save leaves both files.
    #[test]
    fn edits_that_were_saved_need_no_copy() {
        let directory = TestDirectory::new("saved-edits");
        let edits = leave_edits(&directory);
        let (mut file, _) = ConfigFile::open(directory.config_path());
        file.save(&edits.live).unwrap();
        let (file, _) = ConfigFile::open(directory.config_path());
        assert_eq!(file.restore_edits(), (Some(edits), None));
        assert!(directory.copies().is_empty());
    }

    #[test]
    fn broken_files_do_no_harm() {
        let directory = TestDirectory::new("broken");
        let edits_path = directory.0.join("config.toml.unsaved");
        fs::write(&edits_path, "{").unwrap();
        let (file, _) = ConfigFile::open(directory.config_path());
        assert_eq!(file.restore_edits(), (None, None));

        leave_edits(&directory);
        fs::write(directory.config_path(), "version = ").unwrap();
        let (mut file, _) = ConfigFile::open(directory.config_path());
        assert_eq!(file.restore_edits(), (None, None));
        file.keep_edits(None).unwrap();
        assert!(edits_path.exists(), "for the time after the repair");
    }

    #[test]
    fn the_shipped_examples_are_read() {
        for name in ["config.toml", "config-analog.toml"] {
            let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples");
            let (_, config) = ConfigFile::open(examples.join(name));
            assert!(config.is_ok(), "{name}: {config:?}");
        }
    }
}
