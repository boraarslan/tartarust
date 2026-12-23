//! One attached keypad: a thread that owns its control node and a thread that reads its keys. If either
//! ends, also by a panic, both end, and the supervisor may start a new link.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result, anyhow};
use tokio::sync::{oneshot, watch};

use tartarust_hid::{AnalogReader, ControlNode, KeypadControl, Transport};
use tartarust_protocol::device::DeviceMode;

use crate::actuator::Actuator;
use crate::controls::LinkKind;
use crate::device::{self, DeviceCommand, Owner};
use crate::input::DeviceNode;
use crate::input_thread::{
    InputNotice, InputSender, InputThread, LinkInput, PressureInput, input_channel,
};
use crate::ipc_server::{EngineMessage, Pressures};

pub struct LinkParts<Node: ControlNode> {
    pub transport: Transport<Node>,
    pub nodes: Vec<DeviceNode>,
    /// Given in analog mode.
    pub reader: Option<AnalogReader>,
    pub pressures: watch::Sender<Pressures>,
    /// [`crate::input::grab`] outside of tests.
    pub grab: fn(&mut DeviceNode) -> Result<()>,
}

/// What the engine needs to work with a keypad that was taken over.
pub struct Attachment {
    pub firmware: Option<String>,
    pub serial: Option<String>,
    pub commands: Sender<DeviceCommand>,
    pub analog: Option<AnalogLink>,
}

/// The grid sends pressure.
pub struct AnalogLink {
    /// The input thread knows no actuation points until the engine sends them.
    pub input: InputSender,
}

pub struct LinkEnd {
    pub outcome: Result<()>,
    pub was_in_driver_mode: bool,
}

/// Dropping it ends the link and waits until the keypad is in NORMAL mode.
pub struct Link {
    commands: Sender<DeviceCommand>,
    ended: oneshot::Receiver<LinkEnd>,
    thread: Option<JoinHandle<()>>,
}

impl Link {
    pub fn spawn<Node: ControlNode + Send + 'static>(
        parts: LinkParts<Node>,
        engine_sender: Sender<EngineMessage>,
    ) -> Self {
        let (commands, command_receiver) = mpsc::channel();
        let (ended_sender, ended) = oneshot::channel();
        let own_commands = commands.clone();
        let thread = thread::Builder::new()
            .name("tartarust-device".into())
            .spawn(move || {
                // Unwinding ends the input thread and restores NORMAL.
                let end = catch_unwind(AssertUnwindSafe(|| {
                    run(parts, own_commands, &command_receiver, &engine_sender)
                }));
                let end = end.unwrap_or_else(|_| LinkEnd {
                    outcome: Err(anyhow!("the device thread panicked")),
                    was_in_driver_mode: false,
                });
                let _ = engine_sender.send(EngineMessage::Detached);
                let _ = ended_sender.send(end);
            })
            .expect("spawning device thread");

        Link {
            commands,
            ended,
            thread: Some(thread),
        }
    }

    pub fn request_stop(&self) {
        let _ = self.commands.send(DeviceCommand::Stop);
    }

    pub async fn ended(&mut self) -> LinkEnd {
        (&mut self.ended).await.expect("the thread reports its end")
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run<Node: ControlNode>(
    parts: LinkParts<Node>,
    commands: Sender<DeviceCommand>,
    command_receiver: &Receiver<DeviceCommand>,
    engine_sender: &Sender<EngineMessage>,
) -> LinkEnd {
    let mut was_in_driver_mode = false;
    let outcome = (|| {
        // The keypad may still be in DRIVER mode after a crash.
        let control = KeypadControl::open(parts.transport, DeviceMode::Normal)
            .context("taking control of the keypad")?;
        let (firmware, serial) = device::read_identity(&control.transport);

        let (input_sender, messages) =
            input_channel().context("creating a wake-up descriptor for the input thread")?;
        let analog = parts.reader.is_some().then(|| AnalogLink {
            input: input_sender.clone(),
        });
        let mode = match analog {
            Some(_) => DeviceMode::Driver,
            None => DeviceMode::Normal,
        };
        let input = LinkInput {
            kind: LinkKind::Keypad,
            nodes: parts.nodes,
            pressure: parts.reader.map(|reader| PressureInput {
                reader,
                actuator: Actuator::default(),
                pressures: parts.pressures,
            }),
            grab: parts.grab,
        };
        let device_sender = commands.clone();
        let notify = move |notice| {
            let command = match notice {
                InputNotice::Grabbed => DeviceCommand::Grabbed,
                InputNotice::WantsMode(mode) => DeviceCommand::SetMode(mode),
                InputNotice::Ended => DeviceCommand::Stop,
            };
            let _ = device_sender.send(command);
        };
        let input_thread = InputThread::spawn(
            input,
            (input_sender, messages),
            engine_sender.clone(),
            Arc::new(notify),
        );

        let attachment = Attachment {
            firmware,
            serial,
            commands,
            analog,
        };
        let mut owner = Owner::new(control, mode, attachment, engine_sender.clone());
        while let Ok(command) = command_receiver.recv()
            && owner.handle(command, command_receiver).is_continue()
        {}
        was_in_driver_mode = owner.control.mode() == DeviceMode::Driver;
        input_thread.stop()
    })();

    LinkEnd {
        outcome,
        was_in_driver_mode,
    }
}
