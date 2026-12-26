use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Instant;

use evdev::InputEvent;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{oneshot, watch};

use tartarust_ipc::{
    DaemonState, LiveLight, MouseLink, Problem, Refusal, StoreFailure, StoredSetting,
};

use crate::controls::LinkKind;
use crate::device::DeviceCommand;
use crate::engine::{Command, Engine};
use crate::ipc_server::{EngineMessage, Reply};
use crate::key_machine::Frame;
use crate::mouse_link::{LinkEvent, LinkMessage, Wishes};
use crate::services::{SCOPE_PROGRAM, ServiceRequest};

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
    /// What the mouse can be reached through, and the dock.
    pub mouse_links: HashMap<MouseLink, Sender<LinkMessage>>,
    /// What the links were told last.
    pub wishes: Wishes,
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
                outputs.run_commands(&engine, due.commands, due.has_new_state);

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
                        outputs.run_commands(&engine, outcome.commands, outcome.has_new_state);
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
                        if outcome.is_ok() {
                            engine.solve(|problem| {
                                matches!(
                                    problem,
                                    Problem::ConfigEditedByHand | Problem::EditsSetAside { .. }
                                )
                            });
                        }
                        let settings = engine.settings_to_store();
                        let light = engine.light_to_store();
                        if outcome.is_ok() && !(settings.is_empty() && light.is_none()) {
                            outputs.store_in_mouse(&mut engine, settings, light, reply_sender);
                        } else {
                            outputs.publish(&engine);
                            let _ = reply_sender.send(outcome);
                        }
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
                    EngineMessage::Resumed(LinkKind::Keypad) => {
                        // The keypad may have lost it with the power.
                        outputs.send_to_device([engine.active_lighting_command()]);
                    }
                    EngineMessage::Resumed(LinkKind::Mouse(link)) => {
                        if let Some(messages) = outputs.mouse_links.get(&link) {
                            let _ = messages.send(LinkMessage::Resumed);
                        }
                    }
                    EngineMessage::Focus(focus) => {
                        outputs.send_to_device(engine.on_focus(focus));
                    }
                    EngineMessage::Stored {
                        results,
                        light,
                        reply_sender,
                    } => {
                        let outcome = engine.on_stored(results, light);
                        outputs.publish(&engine);
                        let _ = reply_sender.send(outcome);
                    }
                    EngineMessage::SetStored(setting, reply_sender) => {
                        let outcome = engine.set_stored(setting);
                        outputs.publish(&engine);
                        let _ = reply_sender.send(outcome);
                    }
                    EngineMessage::SelectDpiStage(stage, reply_sender) => {
                        let outcome = engine.select_dpi_stage(stage);
                        outputs.publish(&engine);
                        let _ = reply_sender.send(outcome);
                    }
                    EngineMessage::PairMouse(reply_sender) => {
                        let message = LinkMessage::Pair(reply_sender);
                        if let Some(message) = outputs.send_to_link(Some(MouseLink::Dock), message)
                        {
                            message.refuse(Refusal::NoDock);
                        }
                    }
                    EngineMessage::UnpairMouse(mouse, reply_sender) => {
                        let message = LinkMessage::Unpair(mouse, reply_sender);
                        if let Some(message) = outputs.send_to_link(Some(MouseLink::Dock), message)
                        {
                            message.refuse(Refusal::NoDock);
                        }
                    }
                    EngineMessage::MouseLink(link, event) => {
                        match &event {
                            LinkEvent::Attached(messages) => {
                                let _ = messages.send(LinkMessage::Wishes(engine.wishes()));
                                outputs.mouse_links.insert(link, messages.clone());
                            }
                            LinkEvent::Detached => {
                                outputs.mouse_links.remove(&link);
                            }
                            LinkEvent::Dock(_)
                            | LinkEvent::Mouse(_)
                            | LinkEvent::DpiPicked(_)
                            | LinkEvent::ButtonsLost
                            | LinkEvent::ButtonsUnusable { .. }
                            | LinkEvent::ButtonsWork
                            | LinkEvent::Unusable { .. } => {}
                        }
                        outputs.write_frames([engine.on_mouse_link(link, event)]);
                        if let Some(percent) = engine.low_battery_news() {
                            let request = ServiceRequest::TellLowBattery(percent);
                            let _ = outputs.services.send(request);
                        }
                    }
                    EngineMessage::LinkAnswer {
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
                    EngineMessage::ConfigEditedByHand(true) => {
                        engine.report(Problem::ConfigEditedByHand);
                    }
                    EngineMessage::ConfigEditedByHand(false) => {
                        engine.solve(|problem| *problem == Problem::ConfigEditedByHand);
                    }
                    EngineMessage::ProgramStarted { name: started } => {
                        engine.solve(|problem| {
                            matches!(problem, Problem::ProgramNotFound { name }
                                if [started.as_str(), SCOPE_PROGRAM].contains(&name.as_str()))
                        });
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
        // Many events release nothing.
        for frame in frames.into_iter().filter(|frame| !frame.is_empty()) {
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

    /// Returns the message if there is no such link.
    fn send_to_link(&self, link: Option<MouseLink>, message: LinkMessage) -> Option<LinkMessage> {
        match link.and_then(|link| self.mouse_links.get(&link)) {
            Some(messages) => messages.send(message).err().map(|error| error.0),
            None => Some(message),
        }
    }

    /// The config file is written already. The link answers with [`EngineMessage::Stored`].
    fn store_in_mouse(
        &mut self,
        engine: &mut Engine,
        settings: Vec<StoredSetting>,
        light: Option<LiveLight>,
        reply_sender: Reply,
    ) {
        let message = LinkMessage::Store {
            settings,
            light,
            reply_sender,
        };
        if let Some(LinkMessage::Store {
            settings,
            light,
            reply_sender,
        }) = self.send_to_link(engine.online_link(), message)
        {
            let results = settings.into_iter();
            let results = results.map(|setting| (setting, Err(StoreFailure::NotOnline)));
            let light = light.map(|_| Err(StoreFailure::NotOnline));
            let outcome = engine.on_stored(results.collect(), light);
            self.publish(engine);
            let _ = reply_sender.send(outcome);
        }
    }

    /// Publishes before it replies, so that the client never hears of the change too late.
    fn finish_change(
        &mut self,
        engine: &Engine,
        outcome: Result<Vec<DeviceCommand>, Refusal>,
        reply_sender: Reply,
    ) {
        let outcome = outcome.map(|commands| self.send_to_device(commands));
        self.publish(engine);
        let _ = reply_sender.send(outcome);
    }

    /// Tells the clients and the mouse links what is new.
    fn publish(&mut self, engine: &Engine) {
        let wishes = engine.wishes();
        if wishes != self.wishes {
            for messages in self.mouse_links.values() {
                let _ = messages.send(LinkMessage::Wishes(wishes.clone()));
            }
            self.wishes = wishes;
        }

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
    fn run_commands(&mut self, engine: &Engine, commands: Vec<Command>, has_new_state: bool) {
        if has_new_state {
            self.publish(engine);
        }
        for command in commands {
            match command {
                Command::DeviceCommand(device_command) => self.send_to_device([device_command]),
                Command::LaunchProgram(command_line) => {
                    let _ = self
                        .services
                        .send(ServiceRequest::LaunchProgram(command_line));
                }
                Command::ChangeWheel(change) => {
                    let message = LinkMessage::ChangeWheel(change);
                    if self.send_to_link(engine.online_link(), message).is_some() {
                        tracing::debug!(?change, "no mouse is awake for this key");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::{ControlEvent, HoldKey};
    use crate::mouse_link::MouseReport;
    use tartarust_ipc::MouseState;
    use tartarust_ipc::config::Config;
    use tartarust_protocol::control::ControlId;

    fn outputs(engine: &Engine, services: UnboundedSender<ServiceRequest>) -> EngineOutputs {
        EngineOutputs {
            write_frame: Some(Box::new(|_| panic!("a panic for the test"))),
            device: None,
            mouse_links: HashMap::new(),
            wishes: Wishes::default(),
            services,
            state: watch::channel(Arc::new(engine.state())).0,
        }
    }

    #[test]
    fn a_low_battery_of_the_mouse_reaches_the_services() {
        let (engine_sender, engine_receiver) = std::sync::mpsc::channel();
        let (services, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let engine = Engine::new(Config::default_single());
        let outputs = EngineOutputs {
            write_frame: None,
            ..outputs(&engine, services)
        };
        let _ended = spawn_engine(engine, engine_receiver, outputs);
        for percent in [30, 26, 24, 23] {
            let report = MouseReport {
                is_online: true,
                state: MouseState {
                    battery_percent: Some(percent),
                    ..MouseState::default()
                },
            };
            let event = LinkEvent::Mouse(Some(report));
            let message = EngineMessage::MouseLink(MouseLink::Dock, event);
            engine_sender.send(message).unwrap();
        }
        let request = requests.blocking_recv();
        let Some(ServiceRequest::TellLowBattery(percent)) = request else {
            panic!("another request came first");
        };
        assert_eq!(percent, 24);
    }

    #[test]
    fn a_panic_of_the_engine_is_noticed() {
        let (engine_sender, engine_receiver) = std::sync::mpsc::channel();
        let engine = Engine::new(Config::default_single());
        let outputs = outputs(&engine, tokio::sync::mpsc::unbounded_channel().0);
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
