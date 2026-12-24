//! Work that may take long, done outside the engine thread because keys wait there.

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::process::Command;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::oneshot;

use tartarust_ipc::Problem;
use tartarust_ipc::config::Config;

use crate::battery;
use crate::ipc_server::{EngineMessage, Reply};
use crate::state::ConfigFile;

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

/// Handles one request after another, so a later save always writes the later config.
pub async fn run(
    mut requests: UnboundedReceiver<ServiceRequest>,
    config_file: ConfigFile,
    engine_sender: Sender<EngineMessage>,
) {
    let config_file = Arc::new(Mutex::new(config_file));
    while let Some(request) = requests.recv().await {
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
                    Ok(()) => EngineMessage::ProgramStarted,
                    Err(problem) => EngineMessage::Problem(problem),
                });
            }
            ServiceRequest::TellLowBattery(percent) => {
                tracing::info!(percent, "the battery of the mouse is low");
                // On its own, because a desktop that does not answer must not hold up a save.
                tokio::spawn(async move {
                    if let Err(error) = battery::notify(percent).await {
                        tracing::warn!(%error, "the desktop did not take the battery notification");
                    }
                });
            }
            ServiceRequest::Finish(done_sender) => {
                let _ = done_sender.send(());
            }
        }
    }
}

/// Looked up here and not by `systemd-run`, whose exit code does not tell a missing program from one
/// that failed.
fn launch_program(command_line: &[String]) -> Result<(), Problem> {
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
    let mut command = Command::new("systemd-run");
    command
        .args(scope_arguments(&program, arguments))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match command.spawn() {
        Ok(mut child) => {
            // An exited child stays a zombie until it is waited for.
            tokio::spawn(async move { child.wait().await });
        }
        Err(error) => {
            tracing::error!(%error, ?command_line, "failed to run systemd-run");
            return Err(Problem::ProgramNotFound {
                name: "systemd-run".into(),
            });
        }
    }
    Ok(())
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
