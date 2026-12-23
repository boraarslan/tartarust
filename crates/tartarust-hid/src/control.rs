//! In DRIVER mode the keypad sends no normal keystrokes, and closing the control node does not end
//! that mode. [`KeypadControl`] ends it on `Drop`. Signal handling is left to the application: a raw
//! SIGINT kills the process without running `Drop`.

use std::thread::sleep;
use std::time::{Duration, Instant};

use tartarust_protocol::device::{self, DeviceMode};

use crate::discover::discover_control_node;
use crate::error::HidError;
use crate::transport::{ControlNode, HidrawNode, Transport};

/// A mode change may make the keypad reconnect, which removes the control node for a while.
const RESTORE_DEADLINE: Duration = Duration::from_secs(4);
const RESTORE_PAUSE: Duration = Duration::from_millis(250);

/// The control node of a keypad that is in the wanted mode. Dropping it leaves DRIVER mode.
pub struct KeypadControl<Node, Open>
where
    Node: ControlNode,
    Open: FnMut() -> Result<Transport<Node>, HidError>,
{
    pub transport: Transport<Node>,
    open: Open,
    mode: DeviceMode,
}

impl<Node, Open> KeypadControl<Node, Open>
where
    Node: ControlNode,
    Open: FnMut() -> Result<Transport<Node>, HidError>,
{
    /// `open` is called again if the keypad has to be found again to restore NORMAL.
    pub fn open(mut open: Open, mode: DeviceMode) -> Result<Self, HidError> {
        // Built before the mode is set, so that an error on the way also ends in NORMAL.
        let control = Self {
            transport: open()?,
            open,
            mode,
        };
        ensure_mode(&control.transport, mode)?;
        tracing::debug!(?mode, "keypad mode confirmed");
        Ok(control)
    }

    pub fn set_mode(&mut self, mode: DeviceMode) -> Result<(), HidError> {
        // First, so that DRIVER is also ended if only its confirmation got lost.
        self.mode = mode;
        ensure_mode(&self.transport, mode)
    }
}

impl<Node, Open> Drop for KeypadControl<Node, Open>
where
    Node: ControlNode,
    Open: FnMut() -> Result<Transport<Node>, HidError>,
{
    fn drop(&mut self) {
        if self.mode == DeviceMode::Normal {
            return;
        }

        let deadline = Instant::now() + RESTORE_DEADLINE;
        loop {
            match ensure_mode(&self.transport, DeviceMode::Normal) {
                Ok(()) => {
                    tracing::info!("restored device mode: NORMAL (keypad typing OK)");
                    return;
                }
                Err(error) => tracing::debug!(%error, "NORMAL not confirmed yet"),
            }
            if Instant::now() >= deadline {
                tracing::error!(
                    "could not confirm the Tartarus Pro is back in NORMAL mode; \
                     if the keypad does not type, UNPLUG and REPLUG it to restore"
                );
                return;
            }

            sleep(RESTORE_PAUSE);
            // Fails while the old node still exists, because this process has it locked.
            if let Ok(reopened) = (self.open)() {
                self.transport = reopened;
            }
        }
    }
}

/// Writes the mode only if it is a different one: OpenRazer users report keypads that reconnect on
/// every mode command. The keypad with firmware v1.02 does not.
pub fn ensure_mode<Node: ControlNode>(
    transport: &Transport<Node>,
    wanted: DeviceMode,
) -> Result<(), HidError> {
    let read_mode = || {
        let answer = transport.command(&device::get_device_mode())?;
        Ok::<_, HidError>(device::parse_device_mode(&answer)?)
    };
    if read_mode()? == wanted {
        return Ok(());
    }

    transport.command(&device::set_device_mode(wanted))?;
    let reported = read_mode()?;
    if reported != wanted {
        return Err(HidError::WrongMode { wanted, reported });
    }
    Ok(())
}

/// For the abort path. `std::process::abort()` skips `Drop`, so a panic hook must call this first.
/// It ignores the lock, which the panicking process holds itself. Returns whether NORMAL was
/// confirmed.
pub fn restore_normal_best_effort() -> bool {
    discover_control_node()
        .and_then(|path| HidrawNode::open_without_lock(&path))
        .and_then(|node| ensure_mode(&Transport::over(node), DeviceMode::Normal))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Condition, FakeKeypad, Fault};

    type OpenFake = Box<dyn FnMut() -> Result<Transport<FakeKeypad>, HidError>>;

    fn open_fake(
        keypad: &FakeKeypad,
        mode: DeviceMode,
    ) -> Result<KeypadControl<FakeKeypad, OpenFake>, HidError> {
        let keypad = keypad.clone();
        KeypadControl::open(Box::new(move || Ok(Transport::over(keypad.clone()))), mode)
    }

    #[test]
    fn driver_mode_ends_with_the_control() {
        let keypad = FakeKeypad::new(Duration::ZERO);
        let control = open_fake(&keypad, DeviceMode::Driver).unwrap();
        assert_eq!(keypad.mode(), DeviceMode::Driver);
        drop(control);
        assert_eq!(keypad.mode(), DeviceMode::Normal);
    }

    #[test]
    fn a_keypad_left_in_driver_mode_is_repaired_and_a_normal_one_left_alone() {
        let keypad = FakeKeypad::new(Duration::ZERO);
        keypad.set_mode(DeviceMode::Driver);
        drop(open_fake(&keypad, DeviceMode::Normal).unwrap());
        assert_eq!(keypad.mode(), DeviceMode::Normal);
        assert_eq!(keypad.writes().len(), 1);

        drop(open_fake(&keypad, DeviceMode::Normal).unwrap());
        assert_eq!(keypad.writes().len(), 1);
    }

    #[test]
    fn a_failed_start_does_not_leave_driver_mode_behind() {
        let keypad = FakeKeypad::new(Duration::ZERO);
        // The first read of the mode works, the answer to the mode change does not.
        keypad.fail_next([Fault::None, Fault::Rejected]);
        assert!(open_fake(&keypad, DeviceMode::Driver).is_err());
        assert_eq!(keypad.mode(), DeviceMode::Normal);
    }

    #[test]
    fn normal_is_restored_once_the_keypad_is_back() {
        let keypad = FakeKeypad::new(Duration::ZERO);
        let control = open_fake(&keypad, DeviceMode::Driver).unwrap();
        keypad.set_condition(Condition::Gone);

        std::thread::scope(|scope| {
            scope.spawn(|| {
                sleep(Duration::from_millis(100));
                keypad.set_condition(Condition::Answering);
            });
            drop(control);
        });
        assert_eq!(keypad.mode(), DeviceMode::Normal);
    }
}
