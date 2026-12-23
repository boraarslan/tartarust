//! In DRIVER mode the keypad sends no normal keystrokes, and closing the control node does not end
//! that mode. [`KeypadControl`] ends it on `Drop`. Signal handling is left to the application: a raw
//! SIGINT kills the process without running `Drop`.

use std::thread::sleep;
use std::time::Duration;

use tartarust_protocol::device::{self, DeviceMode};

use crate::error::HidError;
use crate::transport::{ControlNode, Transport};

const RESTORE_ATTEMPTS: u32 = 4;
const RESTORE_PAUSE: Duration = Duration::from_millis(250);

/// The control node of a keypad that is in the wanted mode. Dropping it leaves DRIVER mode.
pub struct KeypadControl<Node: ControlNode> {
    pub transport: Transport<Node>,
    mode: DeviceMode,
}

impl<Node: ControlNode> KeypadControl<Node> {
    pub fn open(transport: Transport<Node>, mode: DeviceMode) -> Result<Self, HidError> {
        // Built before the mode is set, so that an error on the way also ends in NORMAL.
        let control = Self { transport, mode };
        ensure_mode(&control.transport, mode)?;
        tracing::debug!(?mode, "keypad mode confirmed");
        Ok(control)
    }

    pub fn mode(&self) -> DeviceMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: DeviceMode) -> Result<(), HidError> {
        // First, so that DRIVER is also ended if only its confirmation got lost.
        self.mode = mode;
        ensure_mode(&self.transport, mode)
    }
}

impl<Node: ControlNode> Drop for KeypadControl<Node> {
    fn drop(&mut self) {
        if self.mode == DeviceMode::Normal {
            return;
        }

        for attempt in 1..=RESTORE_ATTEMPTS {
            match ensure_mode(&self.transport, DeviceMode::Normal) {
                Ok(()) => {
                    tracing::info!("restored device mode: NORMAL (keypad typing OK)");
                    return;
                }
                // It starts in NORMAL when it is plugged in again.
                Err(error) if error.is_gone() => return,
                Err(error) => tracing::debug!(attempt, %error, "NORMAL not confirmed yet"),
            }
            sleep(RESTORE_PAUSE);
        }
        tracing::error!(
            "could not confirm the Tartarus Pro is back in NORMAL mode; \
             if the keypad does not type, UNPLUG and REPLUG it to restore"
        );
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
#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Condition, FakeKeypad, Fault};

    fn open_fake(
        keypad: &FakeKeypad,
        mode: DeviceMode,
    ) -> Result<KeypadControl<FakeKeypad>, HidError> {
        KeypadControl::open(Transport::over(keypad.clone()), mode)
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
    fn normal_is_tried_again_but_not_on_a_keypad_that_is_gone() {
        let keypad = FakeKeypad::new(Duration::ZERO);
        let control = open_fake(&keypad, DeviceMode::Driver).unwrap();
        keypad.fail_next([Fault::Rejected]);
        drop(control);
        assert_eq!(keypad.mode(), DeviceMode::Normal);

        let control = open_fake(&keypad, DeviceMode::Driver).unwrap();
        keypad.set_condition(Condition::Gone);
        let started = std::time::Instant::now();
        drop(control);
        assert!(started.elapsed() < RESTORE_PAUSE);
    }
}
