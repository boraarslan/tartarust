use std::collections::HashSet;
use std::sync::mpsc::{Receiver, Sender};
use std::thread::{self, JoinHandle};

use evdev::{EventSummary, KeyCode};
use tokio::sync::mpsc::UnboundedSender;

use tartarust_ipc::{Request, Response};

use crate::analog_source::ClaimedKeys;
use crate::device::DeviceCommand;
use crate::engine::{Command, Engine, Outcome};
use crate::input::DeviceNode;
use crate::ipc_server::EngineMessage;
use crate::output::{self, OutputCommand};
use crate::services::ServiceRequest;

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
                        let _ = engine_sender.send(EngineMessage::InputLost);
                        return;
                    }
                }
            }
        })
        .expect("spawning reader thread")
}

/// Where the engine sends its results. Sending never waits. That is the rule for the
/// whole engine thread: others may wait for it, but it waits for no device, disk or
/// client, because every key press would wait with it.
pub struct EngineOutputs {
    pub keys: Sender<OutputCommand>,
    pub device: Sender<DeviceCommand>,
    pub services: UnboundedSender<ServiceRequest>,
}

pub fn spawn_engine(
    mut engine: Engine,
    message_receiver: Receiver<EngineMessage>,
    outputs: EngineOutputs,
    daemon_version: &'static str,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("tartarust-engine".into())
        .spawn(move || {
            outputs.send_to_device([engine.active_lighting_command()]);

            for message in message_receiver {
                match message {
                    EngineMessage::Input(code, value) => {
                        let outcome = engine.handle_key(KeyCode(code), value);
                        outputs.dispatch(&engine, outcome);
                    }
                    EngineMessage::Ipc(Request::SaveProfile { .. }, reply_sender) => {
                        let _ = outputs.services.send(ServiceRequest::Save {
                            config: Box::new(engine.config_snapshot()),
                            reply_sender,
                        });
                    }
                    EngineMessage::SaveFinished {
                        outcome,
                        reply_sender,
                    } => {
                        let response = match outcome {
                            Ok(written) => {
                                engine.mark_saved(*written);
                                Response::Ack
                            }
                            Err(message) => Response::Error { message },
                        };
                        let _ = reply_sender.send(response);
                    }
                    EngineMessage::Ipc(request, reply_sender) => {
                        let (response, device_commands) = engine.apply(request, daemon_version);
                        outputs.send_to_device(device_commands);
                        let _ = reply_sender.send(response);
                    }
                    EngineMessage::DeviceInfo(device_info) => engine.set_device_info(device_info),
                    EngineMessage::FocusedApp(window_class) => {
                        outputs.send_to_device(engine.on_focused_app(&window_class));
                    }
                    EngineMessage::InputLost => {
                        let outcome = engine.on_input_lost();
                        outputs.dispatch(&engine, outcome);
                    }
                }
            }
            tracing::debug!("engine thread exiting");
        })
        .expect("spawning engine thread")
}

impl EngineOutputs {
    fn send_to_device(&self, commands: impl IntoIterator<Item = DeviceCommand>) {
        for command in commands {
            let _ = self.device.send(command);
        }
    }

    fn dispatch(&self, engine: &Engine, outcome: Outcome) {
        if !outcome.events.is_empty() {
            let _ = self.keys.send(OutputCommand::Emit(outcome.events));
        }
        for command in outcome.commands {
            match command {
                Command::RunMacro(name) => match engine.macro_steps(&name) {
                    Some(definition) => output::run_macro(&self.keys, &definition.steps),
                    None => tracing::warn!(%name, "macro not found at dispatch"),
                },
                Command::DeviceCommand(device_command) => self.send_to_device([device_command]),
                Command::LaunchProgram(command_line) => {
                    let _ = self
                        .services
                        .send(ServiceRequest::LaunchProgram(command_line));
                }
            }
        }
    }
}
