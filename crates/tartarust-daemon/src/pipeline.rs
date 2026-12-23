use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};

use evdev::{EventSummary, KeyCode};

use crate::analog_source::ClaimedKeys;
use crate::device::DeviceHandle;
use crate::engine::{Command, Engine};
use crate::input::DeviceNode;
use crate::ipc_server::EngineMessage;
use crate::output::{self, OutputCommand};
use crate::state::Config;

/// `drop_keys` holds the codes the analog source synthesizes, whose digital
/// duplicates would fire binds twice. It changes while keys are held, so the down
/// edge decides for that key's up and repeat edges, or a key could stick down.
pub fn spawn_reader(
    mut node: DeviceNode,
    engine_sender: Sender<EngineMessage>,
    drop_keys: ClaimedKeys,
) -> JoinHandle<()> {
    let path = node.path.clone();
    thread::Builder::new()
        .name("tartarust-reader".into())
        .spawn(move || {
            let mut forwarded_down: HashSet<u16> = HashSet::new();
            loop {
                match node.device.fetch_events() {
                    Ok(events) => {
                        for event in events {
                            let EventSummary::Key(_, key_code, value) = event.destructure() else {
                                continue;
                            };
                            let forward = match value {
                                1 => {
                                    let claimed = drop_keys
                                        .read()
                                        .map(|claimed_codes| claimed_codes.contains(&key_code.0))
                                        .unwrap_or(false);
                                    if !claimed {
                                        forwarded_down.insert(key_code.0);
                                    }
                                    !claimed
                                }
                                0 => forwarded_down.remove(&key_code.0),
                                _ => forwarded_down.contains(&key_code.0),
                            };
                            if forward
                                && engine_sender
                                    .send(EngineMessage::Input(key_code.0, value))
                                    .is_err()
                            {
                                return;
                            }
                        }
                    }
                    Err(error) => {
                        tracing::error!(path = %path.display(), ?error, "read error; reader stopping");
                        // The node is gone or revoked and no key-up will arrive.
                        let _ = engine_sender.send(EngineMessage::ReleaseAll);
                        return;
                    }
                }
            }
        })
        .expect("spawning reader thread")
}

pub fn spawn_engine(
    mut engine: Engine,
    message_receiver: std::sync::mpsc::Receiver<EngineMessage>,
    output_sender: Sender<OutputCommand>,
    device: DeviceHandle,
    config_path: PathBuf,
    daemon_version: &'static str,
    quit_sender: tokio::sync::mpsc::UnboundedSender<()>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("tartarust-engine".into())
        .spawn(move || {
            device.send(engine.active_lighting_command());

            for message in message_receiver {
                match message {
                    EngineMessage::Input(code, value) => {
                        let outcome = engine.handle_key(KeyCode(code), value);
                        emit_and_dispatch(
                            &engine,
                            outcome.events,
                            outcome.commands,
                            &output_sender,
                            &device,
                        );
                    }
                    EngineMessage::Ipc(request, reply_sender) => {
                        if matches!(
                            request,
                            tartarust_ipc::Request::GetDeviceInfo
                                | tartarust_ipc::Request::GetStatus
                        ) {
                            engine.set_device_info(device.query_info());
                        }
                        let is_save = matches!(request, tartarust_ipc::Request::SaveProfile { .. });
                        let is_shutdown = matches!(request, tartarust_ipc::Request::Shutdown);
                        let (response, device_commands) = engine.apply(request, daemon_version);
                        for device_command in device_commands {
                            device.send(device_command);
                        }
                        if is_save {
                            // Persist before replying so a failed write reaches the client.
                            let save_response = if persist(&engine, &config_path) {
                                engine.mark_saved();
                                response
                            } else {
                                tartarust_ipc::Response::Error {
                                    message: format!(
                                        "failed to write config to {}",
                                        config_path.display()
                                    ),
                                }
                            };
                            let _ = reply_sender.send(save_response);
                        } else {
                            let _ = reply_sender.send(response);
                        }
                        // Signalled after the reply so the client hears back
                        // before the socket goes away.
                        if is_shutdown {
                            tracing::info!("shutdown requested over IPC");
                            let _ = quit_sender.send(());
                        }
                    }
                    EngineMessage::DeviceInfo(device_info) => engine.set_device_info(device_info),
                    EngineMessage::FocusedApp(window_class) => {
                        for device_command in engine.on_focused_app(&window_class) {
                            device.send(device_command);
                        }
                    }
                    EngineMessage::ReleaseAll => {
                        let events = engine.release_all().events;
                        if !events.is_empty() {
                            let _ = output_sender.send(OutputCommand::Emit(events));
                        }
                    }
                }
            }
            tracing::debug!("engine thread exiting");
        })
        .expect("spawning engine thread")
}

fn emit_and_dispatch(
    engine: &Engine,
    events: Vec<evdev::InputEvent>,
    commands: Vec<Command>,
    output_sender: &Sender<OutputCommand>,
    device: &DeviceHandle,
) {
    if !events.is_empty() {
        let _ = output_sender.send(OutputCommand::Emit(events));
    }
    for command in commands {
        match command {
            Command::RunMacro(name) => match engine.macro_steps(&name) {
                Some(definition) => output::run_macro(output_sender, &definition.steps),
                None => tracing::warn!(%name, "macro not found at dispatch"),
            },
            Command::DeviceCommand(device_command) => device.send(device_command),
            Command::LaunchProgram(command_line) => launch_program(command_line),
        }
    }
}

fn persist(engine: &Engine, path: &Path) -> bool {
    let config: Config = engine.config_snapshot();
    match config.save(path) {
        Ok(()) => true,
        Err(error) => {
            tracing::error!(?error, path = %path.display(), "failed to persist config");
            false
        }
    }
}

fn launch_program(command_line: Vec<String>) {
    let Some((program, arguments)) = command_line.split_first() else {
        tracing::warn!("launch_program with empty command");
        return;
    };
    tracing::info!(?command_line, "launching program");
    match ProcessCommand::new(program).args(arguments).spawn() {
        Ok(mut child) => {
            // Dropping a `Child` does not reap it, so without this it stays a zombie.
            let reaper = thread::Builder::new()
                .name("tartarust-reap".into())
                .spawn(move || {
                    let _ = child.wait();
                });
            if let Err(error) = reaper {
                tracing::error!(?error, "failed to spawn reaper thread");
            }
        }
        Err(error) => tracing::error!(?error, ?command_line, "failed to launch program"),
    }
}
