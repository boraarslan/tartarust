use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use tartarust_ipc::UI_WINDOW_CLASS;

use super::{PRODUCT_NAME, exec_line, is_set, xdg_directory};

const NO_INSTALL_VARIABLE: &str = "TARTARUST_UI_NO_DESKTOP_INSTALL";

/// GPUI cannot set a window icon, so desktops only find it through the installed entry.
const ICON: &str = include_str!("../../assets/tartarust.svg");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteOutcome {
    Written,
    Unchanged,
}

pub fn ensure_desktop_integration() {
    if is_set(NO_INSTALL_VARIABLE) {
        return;
    }
    match install_target() {
        Ok((data_directory, executable)) => {
            if let Err(error) = refresh(&data_directory, &executable) {
                tracing::warn!(%error, "desktop entry/icon install failed; continuing without");
            }
        }
        Err(reason) => tracing::warn!(reason, "skipping desktop entry install"),
    }
}

/// `tartarust-ui install-desktop`, which ignores the opt-out because it was asked for.
pub fn install_desktop_cli() {
    let results = install_target()
        .map_err(|reason| format!("install-desktop: {reason}"))
        .and_then(|(data_directory, executable)| {
            install(&data_directory, &executable)
                .map_err(|error| format!("install-desktop failed: {error}"))
        });

    match results {
        Ok(results) => {
            for (path, outcome) in results {
                let description = match outcome {
                    WriteOutcome::Written => "written",
                    WriteOutcome::Unchanged => "unchanged",
                };
                println!("{} ({description})", path.display());
            }
        }
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    }
}

fn install_target() -> Result<(PathBuf, PathBuf), &'static str> {
    let data_directory = xdg_directory("XDG_DATA_HOME", ".local/share")
        .ok_or("neither XDG_DATA_HOME nor HOME is set")?;
    let executable = std::env::current_exe().map_err(|_| "cannot resolve current_exe")?;
    Ok((data_directory, executable))
}

fn entry_path(data_directory: &Path) -> PathBuf {
    data_directory
        .join("applications")
        // Desktops find the icon of a window through an entry with the name of its class.
        .join(format!("{UI_WINDOW_CLASS}.desktop"))
}

fn icon_path(data_directory: &Path) -> PathBuf {
    data_directory
        .join("icons/hicolor/scalable/apps")
        .join(format!("{PRODUCT_NAME}.svg"))
}

fn install(data_directory: &Path, executable: &Path) -> io::Result<[(PathBuf, WriteOutcome); 2]> {
    let entry_path = entry_path(data_directory);
    let icon_path = icon_path(data_directory);
    let entry_outcome = write_if_changed(&entry_path, desktop_entry(executable).as_bytes())?;
    let icon_outcome = write_if_changed(&icon_path, ICON.as_bytes())?;
    Ok([(entry_path, entry_outcome), (icon_path, icon_outcome)])
}

/// Runs on every launch. An entry that points at another binary which still exists is
/// left alone, or a development build would take over the menu entry of the installed
/// one and break it on the next `cargo clean`.
fn refresh(data_directory: &Path, executable: &Path) -> io::Result<()> {
    let other_install = installed_executable(&entry_path(data_directory))
        .filter(|installed| installed != executable && installed.is_file());
    if let Some(installed) = other_install {
        tracing::info!(
            target_binary = %installed.display(),
            "desktop entry points at another live install; not rewriting Exec"
        );
        write_if_changed(&icon_path(data_directory), ICON.as_bytes())?;
        return Ok(());
    }

    install(data_directory, executable)?;
    Ok(())
}

fn installed_executable(entry_path: &Path) -> Option<PathBuf> {
    let entry = fs::read_to_string(entry_path).ok()?;
    let value = entry.lines().find_map(|line| line.strip_prefix("Exec="))?;
    exec_line::unquote(value)
}

/// A rewrite with the same content would make desktops rescan their caches.
fn write_if_changed(path: &Path, contents: &[u8]) -> io::Result<WriteOutcome> {
    if fs::read(path).is_ok_and(|current| current == contents) {
        return Ok(WriteOutcome::Unchanged);
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, contents)?;
    Ok(WriteOutcome::Written)
}

fn desktop_entry(executable: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Tartarust\n\
         GenericName=Keypad configuration\n\
         Comment=Configure the Razer Tartarus Pro keypad\n\
         Exec={command}\n\
         Icon={PRODUCT_NAME}\n\
         Terminal=false\n\
         Categories=Settings;HardwareSettings;\n\
         StartupWMClass={UI_WINDOW_CLASS}\n",
        command = exec_line::quote(executable),
    )
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    struct TemporaryDirectory(PathBuf);

    impl TemporaryDirectory {
        fn new() -> Self {
            static SEQUENCE: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "tartarust-ui-desktop-test-{}-{}",
                std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn create_executable(&self, relative_path: &str) -> PathBuf {
            let path = self.0.join(relative_path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"").unwrap();
            path
        }

        fn installed_executable(&self) -> Option<PathBuf> {
            installed_executable(&entry_path(&self.0))
        }

        fn entry(&self) -> String {
            fs::read_to_string(entry_path(&self.0)).unwrap()
        }
    }

    impl Drop for TemporaryDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const EXECUTABLE: &str = "/opt/bin/tartarust-ui";

    #[test]
    fn a_fresh_install_writes_the_entry_and_the_icon() {
        let directory = TemporaryDirectory::new();
        let results = install(directory.path(), Path::new(EXECUTABLE)).unwrap();
        assert_eq!(
            results,
            [
                (
                    directory.path().join("applications/tartarust-ui.desktop"),
                    WriteOutcome::Written
                ),
                (
                    directory
                        .path()
                        .join("icons/hicolor/scalable/apps/tartarust.svg"),
                    WriteOutcome::Written
                ),
            ]
        );

        let entry = directory.entry();
        assert!(entry.starts_with("[Desktop Entry]\n"));
        assert!(entry.contains("Exec=/opt/bin/tartarust-ui\n"));
        assert!(entry.contains("Icon=tartarust\n"));
        assert!(entry.contains("StartupWMClass=tartarust-ui\n"));
        assert_eq!(fs::read_to_string(&results[1].0).unwrap(), ICON);
    }

    #[test]
    fn a_second_install_changes_nothing() {
        let directory = TemporaryDirectory::new();
        install(directory.path(), Path::new(EXECUTABLE)).unwrap();
        let [(_, entry), (_, icon)] = install(directory.path(), Path::new(EXECUTABLE)).unwrap();
        assert_eq!(entry, WriteOutcome::Unchanged);
        assert_eq!(icon, WriteOutcome::Unchanged);
    }

    #[test]
    fn a_moved_binary_rewrites_only_the_entry() {
        let directory = TemporaryDirectory::new();
        install(directory.path(), Path::new("/old/tartarust-ui")).unwrap();
        let [(_, entry), (_, icon)] =
            install(directory.path(), Path::new("/new/tartarust-ui")).unwrap();
        assert_eq!(entry, WriteOutcome::Written);
        assert_eq!(icon, WriteOutcome::Unchanged);
        assert_eq!(
            directory.installed_executable().as_deref(),
            Some(Path::new("/new/tartarust-ui"))
        );
    }

    #[test]
    fn a_read_only_directory_is_an_error() {
        let directory = TemporaryDirectory::new();
        let read_only = directory.path().join("readonly");
        fs::create_dir(&read_only).unwrap();
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o555)).unwrap();
        let result = install(&read_only, Path::new(EXECUTABLE));

        // Restored before the assertion, or a failure would leave the directory behind.
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err());
    }

    #[test]
    fn refresh_keeps_the_entry_of_another_live_binary() {
        let directory = TemporaryDirectory::new();
        let installed = directory.create_executable("cargo-bin/tartarust-ui");
        install(directory.path(), &installed).unwrap();
        refresh(
            directory.path(),
            Path::new("/repo/target/debug/tartarust-ui"),
        )
        .unwrap();
        assert_eq!(directory.installed_executable(), Some(installed));
    }

    #[test]
    fn refresh_takes_over_when_the_old_binary_is_gone() {
        let directory = TemporaryDirectory::new();
        install(directory.path(), Path::new("/old/gone/tartarust-ui")).unwrap();
        let executable = directory.create_executable("bin/tartarust-ui");
        refresh(directory.path(), &executable).unwrap();
        assert_eq!(directory.installed_executable(), Some(executable));
    }

    #[test]
    fn refresh_replaces_missing_outdated_and_corrupt_entries() {
        let directory = TemporaryDirectory::new();
        let executable = directory.create_executable("bin/tartarust-ui");
        refresh(directory.path(), &executable).unwrap();
        let expected = directory.entry();

        let outdated = format!("[Desktop Entry]\nExec={}\n", executable.display());
        for stale_entry in [outdated.as_str(), "[Desktop Entry]\nExec=broken %f\n"] {
            fs::write(entry_path(directory.path()), stale_entry).unwrap();
            refresh(directory.path(), &executable).unwrap();
            assert_eq!(directory.entry(), expected);
        }
    }
}
