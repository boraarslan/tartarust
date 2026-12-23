use std::fs::{self, File, OpenOptions};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use super::{PRODUCT_NAME, is_switched_off, xdg_directory};

/// The headless harness sets this: a daemon started there would grab the real keypad.
const NO_AUTOSTART_VARIABLE: &str = "TARTARUST_UI_NO_AUTOSTART";
const DAEMON_BINARY: &str = "tartarust-daemon";

static DAEMON_SPAWNED: AtomicBool = AtomicBool::new(false);

pub fn daemon_was_spawned() -> bool {
    DAEMON_SPAWNED.load(Ordering::Relaxed)
}

pub fn ensure_daemon_running() {
    if is_switched_off(NO_AUTOSTART_VARIABLE) {
        return;
    }
    if UnixStream::connect(tartarust_ipc::socket_path()).is_err() {
        spawn_daemon_detached();
    }
}

pub fn spawn_daemon_detached() {
    let binary = resolve_daemon_binary(std::env::current_exe().ok().as_deref(), Path::is_file);
    let log_path = xdg_directory("XDG_STATE_HOME", ".local/state")
        .map(|directory| directory.join(PRODUCT_NAME).join("daemon.log"));

    let mut command = Command::new(&binary);
    // Its own process group, so Ctrl-C on the UI does not also stop the daemon.
    command.arg("run").stdin(Stdio::null()).process_group(0);
    let log_files = log_path
        .as_deref()
        .and_then(|path| open_for_append(path).zip(open_for_append(path)));
    let log_target = match (&log_path, log_files) {
        (Some(path), Some((standard_output, standard_error))) => {
            command.stdout(standard_output).stderr(standard_error);
            path.display().to_string()
        }
        _ => {
            command.stdout(Stdio::null()).stderr(Stdio::null());
            "(none: state dir unavailable)".to_string()
        }
    };

    match command.spawn() {
        Ok(mut child) => {
            DAEMON_SPAWNED.store(true, Ordering::Relaxed);
            tracing::info!(
                process = child.id(),
                binary = %binary.display(),
                log = %log_target,
                "daemon was not reachable — spawned it detached"
            );
            // An exited child stays a zombie until it is waited for.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(error) => tracing::warn!(
            %error,
            binary = %binary.display(),
            "could not autostart the daemon; UI stays in offline mode"
        ),
    }
}

fn open_for_append(path: &Path) -> Option<File> {
    fs::create_dir_all(path.parent()?).ok()?;
    OpenOptions::new().create(true).append(true).open(path).ok()
}

/// `cargo install` puts both binaries in one directory. Otherwise the bare name is
/// looked up in `PATH`.
fn resolve_daemon_binary(
    current_executable: Option<&Path>,
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    current_executable
        .and_then(Path::parent)
        .map(|directory| directory.join(DAEMON_BINARY))
        .filter(|sibling| exists(sibling))
        .unwrap_or_else(|| PathBuf::from(DAEMON_BINARY))
}

#[cfg(test)]
mod tests {
    use super::*;

    const UI_BINARY: &str = "/opt/bin/tartarust-ui";

    #[test]
    fn an_existing_sibling_is_preferred() {
        let sibling = Path::new("/opt/bin/tartarust-daemon");
        assert_eq!(
            resolve_daemon_binary(Some(Path::new(UI_BINARY)), |path| path == sibling),
            sibling
        );
    }

    #[test]
    fn the_bare_name_is_the_fallback() {
        let bare_name = PathBuf::from(DAEMON_BINARY);
        assert_eq!(
            resolve_daemon_binary(Some(Path::new(UI_BINARY)), |_| false),
            bare_name
        );
        assert_eq!(resolve_daemon_binary(None, |_| true), bare_name);
    }
}
