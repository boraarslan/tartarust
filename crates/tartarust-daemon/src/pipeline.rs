use std::io;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use evdev::InputEvent;
use tokio::sync::mpsc::UnboundedSender;

use tartarust_ipc::{Request, Response};

use crate::device::DeviceCommand;
use crate::engine::{Command, Engine, Frame};
use crate::ipc_server::EngineMessage;
use crate::services::ServiceRequest;

/// Where the engine sends its results. None of this waits. That is the rule for the
/// whole engine thread: others may wait for it, but it waits for no device, disk or
/// client, because every key press would wait with it.
pub struct EngineOutputs<WriteFrame: FnMut(&[InputEvent]) -> io::Result<()>> {
    /// Writes to the virtual keyboard.
    pub write_frame: WriteFrame,
    pub device: Sender<DeviceCommand>,
    pub services: UnboundedSender<ServiceRequest>,
}

pub fn spawn_engine<WriteFrame>(
    mut engine: Engine,
    message_receiver: Receiver<EngineMessage>,
    mut outputs: EngineOutputs<WriteFrame>,
    daemon_version: &'static str,
) -> JoinHandle<()>
where
    WriteFrame: FnMut(&[InputEvent]) -> io::Result<()> + Send + 'static,
{
    thread::Builder::new()
        .name("tartarust-engine".into())
        .spawn(move || {
            outputs.send_to_device([engine.active_lighting_command()]);

            loop {
                let received = match engine.next_deadline() {
                    Some(deadline) => message_receiver
                        .recv_timeout(deadline.saturating_duration_since(Instant::now())),
                    None => message_receiver
                        .recv()
                        .map_err(|_| RecvTimeoutError::Disconnected),
                };
                let now = Instant::now();
                // On every pass, so that a flood of messages cannot hold up a macro.
                let due = engine.run_due(now);
                outputs.write_frames(due.frames);
                outputs.run_commands(due.commands);

                let message = match received {
                    Ok(message) => message,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                match message {
                    EngineMessage::Input {
                        code,
                        value,
                        read_at,
                    } => {
                        let outcome = engine.handle_key(code, value, now);
                        if !outcome.frames.is_empty() {
                            outputs.write_frames(outcome.frames);
                            engine.key_delays.record(read_at.elapsed());
                        }
                        outputs.run_commands(outcome.commands);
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
                    EngineMessage::Resumed => {
                        // The keypad may have lost it with the power.
                        outputs.send_to_device([engine.active_lighting_command()]);
                    }
                    EngineMessage::InputLost => {
                        outputs.write_frames([engine.on_input_lost()]);
                    }
                }
            }
            tracing::debug!("engine thread exiting");
        })
        .expect("spawning engine thread")
}

impl<WriteFrame: FnMut(&[InputEvent]) -> io::Result<()>> EngineOutputs<WriteFrame> {
    fn write_frames(&mut self, frames: impl IntoIterator<Item = Frame>) {
        for frame in frames {
            if let Err(error) = (self.write_frame)(&frame) {
                tracing::warn!(?error, "failed to write to the virtual keyboard");
            }
        }
    }

    fn send_to_device(&self, commands: impl IntoIterator<Item = DeviceCommand>) {
        for command in commands {
            let _ = self.device.send(command);
        }
    }

    fn run_commands(&self, commands: Vec<Command>) {
        for command in commands {
            match command {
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
