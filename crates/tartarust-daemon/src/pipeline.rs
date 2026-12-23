use std::convert::Infallible;
use std::io;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Instant;

use evdev::InputEvent;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use tartarust_ipc::{Request, Response};

use crate::device::DeviceCommand;
use crate::engine::{Command, Engine, Frame};
use crate::ipc_server::EngineMessage;
use crate::services::ServiceRequest;

/// Writes to the virtual keyboard.
pub type WriteFrame = Box<dyn FnMut(&[InputEvent]) -> io::Result<()> + Send>;

/// Where the engine sends its results. None of this waits. That is the rule for the
/// whole engine thread: others may wait for it, but it waits for no device, disk or
/// client, because every key press would wait with it.
pub struct EngineOutputs {
    /// `None` until the virtual keyboard exists.
    pub write_frame: Option<WriteFrame>,
    /// `None` while no keypad is attached.
    pub device: Option<Sender<DeviceCommand>>,
    pub services: UnboundedSender<ServiceRequest>,
}

/// The receiver ends with the thread, which only happens after a panic.
pub fn spawn_engine(
    mut engine: Engine,
    message_receiver: Receiver<EngineMessage>,
    mut outputs: EngineOutputs,
    daemon_version: &'static str,
) -> oneshot::Receiver<Infallible> {
    let (alive_sender, ended) = oneshot::channel();
    thread::Builder::new()
        .name("tartarust-engine".into())
        .spawn(move || {
            let _alive_sender = alive_sender;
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
                    EngineMessage::Output(write_frame) => outputs.write_frame = Some(write_frame),
                    EngineMessage::Attached(attachment) => {
                        outputs.device = Some(attachment.commands);
                        engine.attach(attachment.device_info, attachment.analog);
                        outputs.send_to_device([engine.active_lighting_command()]);
                    }
                    EngineMessage::FocusedApp(window_class) => {
                        outputs.send_to_device(engine.on_focused_app(&window_class));
                    }
                    EngineMessage::Resumed => {
                        // The keypad may have lost it with the power.
                        outputs.send_to_device([engine.active_lighting_command()]);
                    }
                    EngineMessage::Detached => {
                        outputs.device = None;
                        outputs.write_frames([engine.detach()]);
                    }
                }
            }
            tracing::debug!("engine thread exiting");
        })
        .expect("spawning engine thread");
    ended
}

impl EngineOutputs {
    fn write_frames(&mut self, frames: impl IntoIterator<Item = Frame>) {
        let Some(write_frame) = &mut self.write_frame else {
            return;
        };
        for frame in frames {
            if let Err(error) = write_frame(&frame) {
                tracing::warn!(?error, "failed to write to the virtual keyboard");
            }
        }
    }

    fn send_to_device(&self, commands: impl IntoIterator<Item = DeviceCommand>) {
        if let Some(device) = &self.device {
            for command in commands {
                let _ = device.send(command);
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use evdev::KeyCode;
    use tartarust_ipc::config::Config;

    #[test]
    fn a_panic_of_the_engine_is_noticed() {
        let (engine_sender, engine_receiver) = std::sync::mpsc::channel();
        let outputs = EngineOutputs {
            write_frame: Some(Box::new(|_| panic!("a panic for the test"))),
            device: None,
            services: tokio::sync::mpsc::unbounded_channel().0,
        };
        let engine = Engine::new(Config::default_single());
        let mut ended = spawn_engine(engine, engine_receiver, outputs, "test");
        assert!(matches!(
            ended.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));

        let key = EngineMessage::Input {
            code: KeyCode::KEY_A,
            value: 1,
            read_at: Instant::now(),
        };
        engine_sender.send(key).unwrap();
        assert!(ended.blocking_recv().is_err());
    }
}
