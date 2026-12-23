use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use anyhow::Context;
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, EventType, InputEvent, KeyCode, RelativeAxisCode};

use tartarust_ipc::model::MacroStep;

use crate::macros::{MacroAction, lower};

pub enum OutputCommand {
    /// uinput appends the trailing `SYN_REPORT`.
    Emit(Vec<InputEvent>),
    RunMacro {
        actions: Vec<MacroAction>,
        /// Set by the sender and cleared by the output thread when playback ends.
        in_flight: Arc<AtomicBool>,
    },
}

/// Dropping or shutting down joins the output thread, which blocks for as long as
/// any sender clone is alive.
pub struct OutputHandle {
    command_sender: Sender<OutputCommand>,
    join_handle: Option<JoinHandle<()>>,
    /// Empty if sysfs had not listed the virtual device's nodes by spawn time.
    node_paths: Vec<std::path::PathBuf>,
}

impl OutputHandle {
    pub fn sender(&self) -> Sender<OutputCommand> {
        self.command_sender.clone()
    }

    pub fn node_paths(&self) -> &[std::path::PathBuf] {
        &self.node_paths
    }

    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        // The thread's loop ends once every sender is dropped, so swap ours for a dead one.
        let (dead_sender, _dead_receiver) = mpsc::channel();
        self.command_sender = dead_sender;
        if let Some(join_handle) = self.join_handle.take() {
            let _ = join_handle.join();
        }
    }
}

impl Drop for OutputHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn spawn() -> anyhow::Result<OutputHandle> {
    let mut device = build_virtual_device().context("building uinput virtual device")?;
    let node_paths = resolve_node_paths(&mut device);
    let (command_sender, command_receiver) = mpsc::channel::<OutputCommand>();
    let join_handle = thread::Builder::new()
        .name("tartarust-output".into())
        .spawn(move || output_loop(device, command_receiver))
        .context("spawning output thread")?;
    Ok(OutputHandle {
        command_sender,
        join_handle: Some(join_handle),
        node_paths,
    })
}

fn resolve_node_paths(device: &mut VirtualDevice) -> Vec<std::path::PathBuf> {
    // The kernel populates sysfs a moment after the device is built.
    for _ in 0..50 {
        if let Ok(nodes) = device.enumerate_dev_nodes_blocking() {
            let paths: Vec<_> = nodes.flatten().collect();
            if !paths.is_empty() {
                return paths;
            }
        }
        thread::sleep(std::time::Duration::from_millis(10));
    }
    tracing::debug!("virtual device event node did not appear in sysfs in time");
    Vec::new()
}

/// Macros play here so their sleeps never block the engine thread. They skip keys
/// the engine holds, since a macro's release would lift a key a bind still holds.
fn output_loop(mut device: VirtualDevice, command_receiver: Receiver<OutputCommand>) {
    let mut engine_held: HashSet<u16> = HashSet::new();
    for command in command_receiver {
        match command {
            OutputCommand::Emit(events) => {
                for event in &events {
                    if event.event_type() == EventType::KEY {
                        match event.value() {
                            1 => {
                                engine_held.insert(event.code());
                            }
                            0 => {
                                engine_held.remove(&event.code());
                            }
                            _ => {}
                        }
                    }
                }
                if let Err(error) = device.emit(&events) {
                    tracing::warn!(?error, "failed to emit events");
                }
            }
            OutputCommand::RunMacro { actions, in_flight } => {
                for action in actions {
                    match action {
                        MacroAction::Emit(events) => {
                            let events: Vec<InputEvent> = events
                                .into_iter()
                                .filter(|event| {
                                    !(event.event_type() == EventType::KEY
                                        && matches!(event.value(), 0 | 1)
                                        && engine_held.contains(&event.code()))
                                })
                                .collect();
                            if events.is_empty() {
                                continue;
                            }
                            if let Err(error) = device.emit(&events) {
                                tracing::warn!(?error, "failed to emit macro event");
                            }
                        }
                        MacroAction::Delay(duration) => thread::sleep(duration),
                    }
                }
                in_flight.store(false, Ordering::SeqCst);
            }
        }
    }
    tracing::debug!("output thread exiting; virtual device will be destroyed");
}

thread_local! {
    static IN_FLIGHT: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// One macro per posting thread is queued or playing, and further requests are
/// dropped, or repeated taps during a long macro would fill the unbounded channel.
/// Only the engine thread posts.
pub fn run_macro(command_sender: &Sender<OutputCommand>, steps: &[MacroStep]) {
    IN_FLIGHT.with_borrow_mut(|slot| {
        let in_flight = slot.get_or_insert_with(|| Arc::new(AtomicBool::new(false)));
        if in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            tracing::debug!("a macro is already queued or playing; dropping this request");
            return;
        }

        let actions = lower(steps);
        let command = OutputCommand::RunMacro {
            actions,
            in_flight: Arc::clone(in_flight),
        };
        if command_sender.send(command).is_err() {
            // With the output thread gone, nothing else would ever clear the guard.
            in_flight.store(false, Ordering::SeqCst);
        }
    });
}

fn build_virtual_device() -> std::io::Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    // The kernel silently drops events for undeclared codes, so declare the whole range.
    for code in 0u16..0x300 {
        keys.insert(KeyCode(code));
    }

    let mut axes = AttributeSet::<RelativeAxisCode>::new();
    axes.insert(RelativeAxisCode::REL_X);
    axes.insert(RelativeAxisCode::REL_Y);
    axes.insert(RelativeAxisCode::REL_WHEEL);
    axes.insert(RelativeAxisCode::REL_HWHEEL);
    axes.insert(RelativeAxisCode::REL_WHEEL_HI_RES);
    axes.insert(RelativeAxisCode::REL_HWHEEL_HI_RES);

    VirtualDevice::builder()?
        .name("tartarust")
        .with_keys(&keys)?
        .with_relative_axes(&axes)?
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset_guard() {
        // libtest may reuse a thread between tests, and the guard is thread-local.
        IN_FLIGHT.with_borrow_mut(|slot| *slot = None);
    }

    fn steps() -> Vec<MacroStep> {
        vec![
            MacroStep::Press {
                key_name: "KEY_A".into(),
            },
            MacroStep::Release {
                key_name: "KEY_A".into(),
            },
        ]
    }

    #[test]
    fn macro_request_dropped_while_one_is_in_flight() {
        reset_guard();
        let (command_sender, command_receiver) = mpsc::channel::<OutputCommand>();

        run_macro(&command_sender, &steps());
        run_macro(&command_sender, &steps());
        run_macro(&command_sender, &steps());
        let queued: Vec<_> = command_receiver.try_iter().collect();
        assert_eq!(queued.len(), 1, "only the first macro may be queued");

        let OutputCommand::RunMacro { in_flight, .. } = &queued[0] else {
            panic!("expected a RunMacro command");
        };
        in_flight.store(false, Ordering::SeqCst);

        run_macro(&command_sender, &steps());
        assert_eq!(
            command_receiver.try_iter().count(),
            1,
            "a macro posted after playback ended must be queued"
        );
    }

    #[test]
    fn failed_send_releases_the_guard() {
        reset_guard();
        let (dead_sender, dead_receiver) = mpsc::channel::<OutputCommand>();
        drop(dead_receiver);
        run_macro(&dead_sender, &steps());

        let (command_sender, command_receiver) = mpsc::channel::<OutputCommand>();
        run_macro(&command_sender, &steps());
        assert_eq!(command_receiver.try_iter().count(), 1);
    }
}
