//! Work that may take long, done outside the engine thread because keys wait there.

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use tokio::process::Command;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::oneshot;

use tartarust_ipc::Response;

use crate::ipc_server::EngineMessage;
use crate::state::Config;

pub enum ServiceRequest {
    /// Answered through [`EngineMessage::SaveFinished`], so that the engine knows what is
    /// on disk before the client does.
    Save {
        config: Box<Config>,
        reply_sender: oneshot::Sender<Response>,
    },
    LaunchProgram(Vec<String>),
    /// Answered when everything requested before it is done.
    Finish(oneshot::Sender<()>),
}

/// Handles one request after another, so a later save always writes the later config.
pub async fn run(
    mut requests: UnboundedReceiver<ServiceRequest>,
    config_path: PathBuf,
    engine_sender: Sender<EngineMessage>,
) {
    while let Some(request) = requests.recv().await {
        match request {
            ServiceRequest::Save {
                config,
                reply_sender,
            } => {
                let path = config_path.clone();
                let written =
                    tokio::task::spawn_blocking(move || config.save(&path).map(|()| config)).await;
                let outcome = match written {
                    Ok(Ok(config)) => Ok(config),
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(panic) => Err(format!("the save worker failed: {panic}")),
                };
                if let Err(error) = &outcome {
                    tracing::error!(%error, "failed to persist config");
                }
                let _ = engine_sender.send(EngineMessage::SaveFinished {
                    outcome,
                    reply_sender,
                });
            }
            ServiceRequest::LaunchProgram(command_line) => launch_program(&command_line),
            ServiceRequest::Finish(done_sender) => {
                let _ = done_sender.send(());
            }
        }
    }
}

fn launch_program(command_line: &[String]) {
    let Some((program, arguments)) = command_line.split_first() else {
        tracing::warn!("launch_program with empty command");
        return;
    };

    tracing::info!(?command_line, "launching program");
    match Command::new(program).args(arguments).spawn() {
        Ok(mut child) => {
            // An exited child stays a zombie until it is waited for.
            tokio::spawn(async move { child.wait().await });
        }
        Err(error) => tracing::error!(?error, ?command_line, "failed to launch program"),
    }
}
