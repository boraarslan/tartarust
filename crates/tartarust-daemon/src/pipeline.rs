use std::convert::Infallible;
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Instant;

use evdev::InputEvent;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{oneshot, watch};

use tartarust_ipc::{DaemonState, Problem, Refusal};

use crate::device::DeviceCommand;
use crate::dock::{DockEvent, DockMessage};
use crate::engine::{Command, Engine};
use crate::ipc_server::{EngineMessage, Reply};
use crate::key_machine::Frame;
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
    /// `None` while no dock is plugged in.
    pub dock: Option<Sender<DockMessage>>,
    pub services: UnboundedSender<ServiceRequest>,
    /// The newest state. Slow readers skip older ones.
    pub state: watch::Sender<Arc<DaemonState>>,
}

/// The receiver ends with the thread, which only happens after a panic.
pub fn spawn_engine(
    mut engine: Engine,
    message_receiver: Receiver<EngineMessage>,
    mut outputs: EngineOutputs,
) -> oneshot::Receiver<Infallible> {
    let (alive_sender, ended) = oneshot::channel();
    thread::Builder::new()
        .name("tartarust-engine".into())
        .spawn(move || {
            let _alive_sender = alive_sender;
            outputs.publish(&engine);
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
                outputs.run_commands(&engine, due.commands);

                let message = match received {
                    Ok(message) => message,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                match message {
                    EngineMessage::Input { event, read_at } => {
                        let outcome = engine.on_control(event, now);
                        if !outcome.frames.is_empty() {
                            outputs.write_frames(outcome.frames);
                            engine.key_delays.record(read_at.elapsed());
                        }
                        outputs.run_commands(&engine, outcome.commands);
                        continue;
                    }
                    EngineMessage::GetKeyDelays(reply_sender) => {
                        let _ = reply_sender.send(engine.key_delays.summary());
                    }
                    EngineMessage::Save(reply_sender) => match engine.settings.to_save() {
                        Ok(config) => {
                            let _ = outputs.services.send(ServiceRequest::Save {
                                config: Box::new(config),
                                reply_sender,
                            });
                        }
                        Err(refusal) => {
                            let _ = reply_sender.send(Err(refusal));
                        }
                    },
                    EngineMessage::Edit(edit, reply_sender) => {
                        let outcome = engine.edit(edit);
                        outputs.finish_change(&engine, outcome, reply_sender);
                    }
                    EngineMessage::SelectProfile(device, profile, reply_sender) => {
                        let outcome = engine.select_profile(device, &profile);
                        outputs.finish_change(&engine, outcome, reply_sender);
                    }
                    EngineMessage::Discard(reply_sender) => {
                        let outcome = engine.discard();
                        outputs.finish_change(&engine, outcome, reply_sender);
                    }
                    EngineMessage::SaveFinished {
                        outcome,
                        reply_sender,
                    } => {
                        let outcome = outcome
                            .map(|written| engine.settings.mark_saved(*written))
                            .map_err(|detail| Refusal::SaveFailed { detail });
                        outputs.publish(&engine);
                        let _ = reply_sender.send(outcome);
                    }
                    EngineMessage::Output(write_frame) => {
                        outputs.write_frame = Some(write_frame);
                        engine
                            .solve(|problem| matches!(problem, Problem::NoVirtualKeyboard { .. }));
                    }
                    EngineMessage::KeyHeld => engine.on_key_held(),
                    EngineMessage::Attached(attachment) => {
                        outputs.device = Some(attachment.commands);
                        engine.attach(attachment.firmware, attachment.serial, attachment.analog);
                        outputs.send_to_device([engine.active_lighting_command()]);
                    }
                    EngineMessage::PressureLost => engine.on_pressure_lost(),
                    EngineMessage::Detached => {
                        outputs.device = None;
                        outputs.write_frames([engine.detach()]);
                    }
                    EngineMessage::Resumed => {
                        // The keypad may have lost it with the power.
                        outputs.send_to_device([engine.active_lighting_command()]);
                        if let Some(dock) = &outputs.dock {
                            let _ = dock.send(DockMessage::Resumed);
                        }
                    }
                    EngineMessage::Focus(focus) => {
                        outputs.send_to_device(engine.on_focus(focus));
                    }
                    EngineMessage::PairMouse(reply_sender) => {
                        outputs.ask_dock(DockMessage::Pair(reply_sender));
                    }
                    EngineMessage::UnpairMouse(mouse, reply_sender) => {
                        outputs.ask_dock(DockMessage::Unpair(mouse, reply_sender));
                    }
                    EngineMessage::Dock(event) => {
                        match &event {
                            DockEvent::Attached { messages, .. } => {
                                let light = engine.settings.live().dock.clone();
                                let _ = messages.send(DockMessage::Start(light));
                                outputs.dock = Some(messages.clone());
                            }
                            DockEvent::Detached => outputs.dock = None,
                            DockEvent::Slots(_) | DockEvent::Pairing(_) => {}
                        }
                        engine.on_dock(event);
                    }
                    EngineMessage::DockAnswer {
                        outcome,
                        reply_sender,
                    } => {
                        outputs.publish(&engine);
                        let _ = reply_sender.send(outcome);
                    }
                    EngineMessage::Problem(problem) => engine.report(problem),
                    EngineMessage::KeypadAbsent => {
                        engine.solve(|problem| matches!(problem, Problem::KeypadUnusable { .. }));
                    }
                    EngineMessage::ProgramStarted => {
                        engine.solve(|problem| matches!(problem, Problem::ProgramNotFound { .. }));
                    }
                }
                outputs.publish(&engine);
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

    fn ask_dock(&self, message: DockMessage) {
        let unsent = match &self.dock {
            Some(dock) => dock.send(message).err().map(|error| error.0),
            None => Some(message),
        };
        if let Some(DockMessage::Pair(reply_sender) | DockMessage::Unpair(_, reply_sender)) = unsent
        {
            let _ = reply_sender.send(Err(Refusal::NoDock));
        }
    }

    /// Publishes before it replies, so that the client never hears of the change too late.
    fn finish_change(
        &self,
        engine: &Engine,
        outcome: Result<Vec<DeviceCommand>, Refusal>,
        reply_sender: Reply,
    ) {
        let outcome = outcome.map(|commands| self.send_to_device(commands));
        if let Some(dock) = &self.dock {
            let _ = dock.send(DockMessage::Light(engine.settings.live().dock.clone()));
        }
        self.publish(engine);
        let _ = reply_sender.send(outcome);
    }

    fn publish(&self, engine: &Engine) {
        let state = engine.state();
        self.state.send_if_modified(|published| {
            let is_new = **published != state;
            if is_new {
                *published = Arc::new(state);
            }
            is_new
        });
    }

    /// A key can switch the profile, which is part of the state.
    fn run_commands(&self, engine: &Engine, commands: Vec<Command>) {
        if commands.is_empty() {
            return;
        }
        self.publish(engine);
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
    use crate::controls::{ControlEvent, HoldKey};
    use tartarust_ipc::config::Config;
    use tartarust_protocol::control::ControlId;

    #[test]
    fn a_panic_of_the_engine_is_noticed() {
        let (engine_sender, engine_receiver) = std::sync::mpsc::channel();
        let engine = Engine::new(Config::default_single());
        let outputs = EngineOutputs {
            write_frame: Some(Box::new(|_| panic!("a panic for the test"))),
            device: None,
            dock: None,
            services: tokio::sync::mpsc::unbounded_channel().0,
            state: watch::channel(Arc::new(engine.state())).0,
        };
        let mut ended = spawn_engine(engine, engine_receiver, outputs);
        assert!(matches!(
            ended.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));

        let key = EngineMessage::Input {
            event: ControlEvent {
                key: HoldKey::keypad(ControlId::ThumbButton),
                is_down: true,
            },
            read_at: Instant::now(),
        };
        engine_sender.send(key).unwrap();
        assert!(ended.blocking_recv().is_err());
    }
}
