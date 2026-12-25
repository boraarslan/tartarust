//! Work that may take long, done outside the engine thread because keys wait there.

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::process::Command;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::{oneshot, watch};
use tokio::time::MissedTickBehavior;

use tartarust_ipc::config::Config;
use tartarust_ipc::{DaemonState, Problem, Settings};

use crate::battery;
use crate::ipc_server::{EngineMessage, Reply};
use crate::state::{ConfigFile, UnsavedEdits};

/// How often unsaved edits are written at most, and the config file is looked at while there are some.
const UNSAVED_PAUSE: Duration = Duration::from_secs(2);
/// Starts every other program.
pub const SCOPE_PROGRAM: &str = "systemd-run";

pub enum ServiceRequest {
    /// Answered through [`EngineMessage::SaveFinished`], so that the engine knows what is
    /// on disk before the client does.
    Save {
        config: Box<Config>,
        reply_sender: Reply,
    },
    LaunchProgram(Vec<String>),
    /// The battery of the mouse has fallen to this many percent.
    TellLowBattery(u8),
    /// Answered when everything requested before it is done.
    Finish(oneshot::Sender<()>),
}

/// Handles one request after another, so a later save always writes the later config. In between, it
/// keeps the unsaved edits on disk.
pub async fn run(
    mut requests: UnboundedReceiver<ServiceRequest>,
    config_file: ConfigFile,
    engine_sender: Sender<EngineMessage>,
    mut state: watch::Receiver<Arc<DaemonState>>,
) {
    let config_file = Arc::new(Mutex::new(config_file));
    let mut unsaved_tick = tokio::time::interval(UNSAVED_PAUSE);
    unsaved_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    state.mark_changed();
    loop {
        let is_unsaved = !state.borrow().unsaved.is_empty();
        let request = tokio::select! {
            request = requests.recv() => match request {
                Some(request) => request,
                None => return,
            },
            _ = unsaved_tick.tick(), if is_unsaved => {
                keep_edits(&config_file, &state, &engine_sender).await;
                continue;
            }
            Ok(()) = state.changed() => {
                if state.borrow_and_update().unsaved.is_empty() {
                    keep_edits(&config_file, &state, &engine_sender).await;
                }
                continue;
            }
        };
        match request {
            ServiceRequest::Save {
                config,
                reply_sender,
            } => {
                let file = config_file.clone();
                let written = tokio::task::spawn_blocking(move || {
                    let mut file = file.lock().unwrap_or_else(PoisonError::into_inner);
                    file.save(&config).map(|()| config)
                })
                .await;
                let outcome =
                    written.unwrap_or_else(|panic| Err(format!("the save worker failed: {panic}")));
                if let Err(error) = &outcome {
                    tracing::error!(%error, "failed to persist config");
                }
                let _ = engine_sender.send(EngineMessage::SaveFinished {
                    outcome,
                    reply_sender,
                });
            }
            ServiceRequest::LaunchProgram(command_line) => {
                let _ = engine_sender.send(match launch_program(&command_line) {
                    Ok(name) => EngineMessage::ProgramStarted { name },
                    Err(problem) => EngineMessage::Problem(problem),
                });
            }
            ServiceRequest::TellLowBattery(percent) => {
                tracing::info!(percent, "the battery of the mouse is low");
                // On its own, because a desktop that does not answer must not hold up a save.
                tokio::spawn(async move {
                    let outcome = match zbus::Connection::session().await {
                        Ok(desktop) => battery::notify(&desktop, percent).await,
                        Err(error) => Err(error),
                    };
                    if let Err(error) = outcome {
                        tracing::warn!(%error, "the desktop did not take the battery notification");
                    }
                });
            }
            ServiceRequest::Finish(done_sender) => {
                keep_edits(&config_file, &state, &engine_sender).await;
                let _ = done_sender.send(());
            }
        }
    }
}

/// Also tells the engine whether the user has changed the config file since the daemon read it, which
/// only matters while something is unsaved.
async fn keep_edits(
    config_file: &Arc<Mutex<ConfigFile>>,
    state: &watch::Receiver<Arc<DaemonState>>,
    engine_sender: &Sender<EngineMessage>,
) {
    let state = state.borrow().clone();
    let Settings::Loaded(live) = &state.settings else {
        return;
    };
    let is_unsaved = !state.unsaved.is_empty();
    let edits = is_unsaved.then(|| UnsavedEdits {
        live: (**live).clone(),
        waiting: {
            let waiting = state.naga.waiting.iter();
            waiting.map(|waiting| waiting.setting.clone()).collect()
        },
    });

    let file = config_file.clone();
    let work = tokio::task::spawn_blocking(move || {
        let mut file = file.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = file.keep_edits(edits) {
            tracing::error!(%error, "cannot keep the unsaved edits on disk");
        }
        is_unsaved && file.is_edited_by_hand()
    });
    let is_edited = work.await.unwrap_or(false);
    if is_edited != state.problems.contains(&Problem::ConfigEditedByHand) {
        let _ = engine_sender.send(EngineMessage::ConfigEditedByHand(is_edited));
    }
}

/// Looked up here and not by [`SCOPE_PROGRAM`], whose exit code does not tell a missing program from one
/// that failed. Returns the name of the program.
fn launch_program(command_line: &[String]) -> Result<String, Problem> {
    let (name, arguments) = match command_line.split_first() {
        Some((name, arguments)) => (name.as_str(), arguments),
        None => ("", &[][..]),
    };
    let search_path = std::env::var_os("PATH").unwrap_or_default();
    let Some(program) = find_program(name, &search_path) else {
        tracing::error!(%name, "cannot launch this program: it was not found");
        return Err(Problem::ProgramNotFound { name: name.into() });
    };

    tracing::info!(?command_line, "launching program");
    let mut command = Command::new(SCOPE_PROGRAM);
    command
        .args(scope_arguments(&program, arguments))
        // The daemon's own group gets the signals of a terminal that it was started from.
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        // Its errors go where the messages of the daemon go, which is the journal for the service.
        .stderr(Stdio::inherit());
    if let Some(home) = std::env::home_dir() {
        command.current_dir(home);
    }
    let mut child = command.spawn().map_err(|error| {
        tracing::error!(%error, ?command_line, "failed to run {SCOPE_PROGRAM}");
        Problem::ProgramNotFound {
            name: SCOPE_PROGRAM.into(),
        }
    })?;

    let started_name = name.to_owned();
    tokio::spawn(async move {
        match child.wait().await {
            Ok(status) if !status.success() => {
                tracing::warn!(name = started_name, %status, "a program ended with an error");
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "cannot wait for a program"),
        }
    });
    Ok(name.to_owned())
}

/// In a scope of its own the program does not end with the daemon's service.
fn scope_arguments(program: &Path, arguments: &[String]) -> Vec<OsString> {
    // Without the last option systemd would replace a `$` in the arguments.
    let options = [
        "--user",
        "--scope",
        "--collect",
        "--quiet",
        "--expand-environment=no",
        "--",
    ];
    options
        .into_iter()
        .map(OsString::from)
        .chain([program.into()])
        .chain(arguments.iter().map(OsString::from))
        .collect()
}

fn find_program(name: &str, search_path: &OsStr) -> Option<PathBuf> {
    let is_executable = |path: &PathBuf| {
        path.metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    };
    if name.contains('/') {
        return Some(PathBuf::from(name)).filter(is_executable);
    }
    std::env::split_paths(search_path)
        .map(|directory| directory.join(name))
        .find(is_executable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_reach_the_program_unchanged() {
        let arguments = [
            "$HOME".to_string(),
            "two words".to_string(),
            "--user".to_string(),
        ];
        let command = scope_arguments(Path::new("/bin/echo"), &arguments);
        let separator = command.iter().position(|part| part == "--").unwrap();
        assert!(command[..separator].contains(&"--expand-environment=no".into()));
        assert_eq!(
            command[separator + 1..],
            ["/bin/echo", "$HOME", "two words", "--user"]
        );
    }

    #[test]
    fn only_executable_files_count_as_programs() {
        let search_path = OsStr::new("/nonexistent:/usr/bin:/bin");
        let shell = find_program("sh", search_path).expect("every system has a shell");
        assert!(shell.is_absolute());
        assert_eq!(find_program("no-such-program", search_path), None);
        assert_eq!(
            find_program("/bin/sh", OsStr::new("")),
            Some("/bin/sh".into())
        );
        assert_eq!(find_program("/etc/passwd", search_path), None);
        assert_eq!(find_program("/usr/bin", search_path), None);
    }
}
