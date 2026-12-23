//! The config file.

use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use tartarust_ipc::config::{Config, ConfigError};

use crate::settings::InvalidSettings;

pub struct ConfigFile {
    path: PathBuf,
    /// What the daemon last read or wrote. Any other content was put there by someone else.
    known_text: Option<String>,
}

impl ConfigFile {
    /// Without a file there is the default config.
    pub fn open(path: PathBuf) -> (Self, Result<Config, InvalidSettings>) {
        let text = match fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => {
                let reason = format!("reading {}: {error}", path.display());
                let known_text = None;
                let file = ConfigFile { path, known_text };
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
        let file = ConfigFile {
            path,
            known_text: text,
        };
        (file, config)
    }

    pub fn save(&mut self, config: &Config) -> Result<(), String> {
        let text = config.to_toml();
        self.keep_foreign_text()
            .map_err(|error| format!("keeping a copy of {}: {error}", self.path.display()))?;
        write_durably(&self.path, &text)
            .map_err(|error| format!("writing {}: {error}", self.path.display()))?;
        self.known_text = Some(text);
        Ok(())
    }

    /// A save would overwrite what the user has written into the file since the daemon read it.
    fn keep_foreign_text(&self) -> io::Result<()> {
        let current = match fs::read(&self.path) {
            Ok(current) => current,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let known = self.known_text.as_ref().map(String::as_bytes);
        if known == Some(&current[..]) {
            return Ok(());
        }

        let mut name = self.path.clone().into_os_string();
        name.push(format!(
            ".{}",
            humantime::format_rfc3339_seconds(SystemTime::now())
        ));
        fs::write(&name, current)?;
        tracing::warn!(copy = %Path::new(&name).display(), "the config file was changed by hand; its content is in the copy");
        Ok(())
    }
}

/// The temporary file is synced before the rename, or a power loss could leave an empty config.
fn write_durably(path: &Path, text: &str) -> io::Result<()> {
    let directory = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(directory)?;
    let temporary_path = path.with_extension("toml.tmp");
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
        file.save(&config).unwrap();
        assert_eq!(directory.copies(), [by_hand]);
        file.save(&config).unwrap();
        assert_eq!(directory.copies().len(), 1, "only the foreign text");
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
