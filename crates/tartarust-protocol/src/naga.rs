//! The Naga V3 Pro, recorded with firmware 1.00.09, see `docs/research/12-naga-v3-pro-handshake.md`.
//!
//! Its special buttons can send a key live, in normal mode. A button without a bind keeps what it does
//! by itself. The keys arrive on the interface of the side plate.

use serde::{Deserialize, Serialize};

use crate::control::NagaControl;
use crate::mouse_link::{Address, READ, Store, command};
use crate::report::RazerReport;

/// What is fitted to the side of the mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidePlate {
    None,
    Two,
    Six,
    Twelve,
}

impl SidePlate {
    pub(crate) fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(SidePlate::None),
            1 => Some(SidePlate::Two),
            3 => Some(SidePlate::Twelve),
            4 => Some(SidePlate::Six),
            _ => None,
        }
    }
}

pub fn get_side_plate(address: Address) -> RazerReport {
    command(address, 0x00, 0xB9, 0x01, &[])
}

pub fn parse_side_plate(answer: &RazerReport) -> Option<SidePlate> {
    SidePlate::from_byte(answer.arguments[0])
}

pub fn get_battery(address: Address) -> RazerReport {
    command(address, 0x07, 0x80, 0x02, &[])
}

pub fn parse_battery_percent(answer: &RazerReport) -> u8 {
    let level = u16::from(answer.arguments[1]);
    (level * 100 / 255) as u8
}

/// The button's number in the mouse, the HID usage that the driver lets it send, and the evdev name of
/// that key. They are the keys F13 to F20, which mean nothing to most programs, should one get through.
#[rustfmt::skip]
const SPECIAL_BUTTONS: [(NagaControl, u8, u8, &str); 8] = [
    (NagaControl::DpiUp, 0x0B, 0x68, "KEY_F13"),
    (NagaControl::DpiDown, 0x0C, 0x69, "KEY_F14"),
    (NagaControl::ScrollMode, 0x6A, 0x6A, "KEY_F15"),
    (NagaControl::AiPrompt, 0x80, 0x6B, "KEY_F16"),
    (NagaControl::RingFinger, 0x39, 0x6C, "KEY_F17"),
    (NagaControl::ProfileButton, 0x0E, 0x6D, "KEY_F18"),
    (NagaControl::TiltLeft, 0x34, 0x6E, "KEY_F19"),
    (NagaControl::TiltRight, 0x35, 0x6F, "KEY_F20"),
];

const BUTTON_CLASS: u8 = 0x02;
const BUTTON: u8 = 0x0C;
/// The mouse has a second table, which this driver leaves alone.
const NORMAL_LAYER: u8 = 0x00;
const SENDS_KEY: [u8; 3] = [0x02, 0x01, 0x00];

/// A button that does something by itself unless the driver lets it send a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SpecialButton(usize);

impl SpecialButton {
    pub fn all() -> impl Iterator<Item = Self> {
        (0..SPECIAL_BUTTONS.len()).map(SpecialButton)
    }

    pub fn control(self) -> NagaControl {
        SPECIAL_BUTTONS[self.0].0
    }

    /// The evdev name of the key that it sends for the driver.
    pub fn key_name(self) -> &'static str {
        SPECIAL_BUTTONS[self.0].3
    }

    pub fn send_key(self, address: Address) -> RazerReport {
        let (_, number, usage, _) = SPECIAL_BUTTONS[self.0];
        let [kind, length, modifiers] = SENDS_KEY;
        let arguments = [
            Store::Live as u8,
            number,
            NORMAL_LAYER,
            kind,
            length,
            modifiers,
            usage,
        ];
        command(address, BUTTON_CLASS, BUTTON, 0x0A, &arguments)
    }

    pub fn get_function(self, address: Address, store: Store) -> RazerReport {
        let arguments = [store as u8, SPECIAL_BUTTONS[self.0].1, NORMAL_LAYER];
        command(address, BUTTON_CLASS, READ | BUTTON, 0x0A, &arguments)
    }

    /// Whether two answers to [`SpecialButton::get_function`] tell the same function.
    pub fn is_same_function(first: &RazerReport, second: &RazerReport) -> bool {
        // The third byte differs after a button was written, without any effect.
        first.arguments[3..] == second.arguments[3..]
    }

    /// Lets the button do what it answered to [`SpecialButton::get_function`].
    pub fn set_function(self, address: Address, answer: &RazerReport) -> RazerReport {
        let mut arguments = answer.arguments;
        arguments[0] = Store::Live as u8;
        arguments[2] = NORMAL_LAYER;
        command(address, BUTTON_CLASS, BUTTON, 0x0A, &arguments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUSE: Address = Address::FirstMouse;

    fn answer(request: RazerReport, arguments: &[u8]) -> RazerReport {
        let mut answer = request;
        answer.arguments[..arguments.len()].copy_from_slice(arguments);
        answer
    }

    /// The bytes that made the buttons of the user's mouse send F13 to F20 and back.
    #[test]
    fn buttons_are_written_as_on_the_mouse() {
        let ai_prompt = SpecialButton::all()
            .find(|button| button.control() == NagaControl::AiPrompt)
            .unwrap();
        let written = ai_prompt.send_key(MOUSE);
        assert_eq!((written.command_class, written.command_id), (0x02, 0x0C));
        assert_eq!(written.data_size, 0x0A);
        assert_eq!(written.arguments[..8], [0, 0x80, 0, 2, 1, 0, 0x6B, 0]);

        for button in SpecialButton::all() {
            let request = button.get_function(MOUSE, Store::Stored);
            let number = request.arguments[1];
            assert_eq!(request.arguments[..3], [1, number, 0]);
            let stored = answer(request, &[1, number, 1, 0x0E, 1, 0x68, 0, 0x14, 0, 0]);
            let restored = button.set_function(MOUSE, &stored);
            assert_eq!(
                restored.arguments[..10],
                [0, number, 0, 0x0E, 1, 0x68, 0, 0x14, 0, 0],
                "live, and otherwise the same"
            );
            let live = answer(
                button.get_function(MOUSE, Store::Live),
                &restored.arguments[..10],
            );
            assert!(SpecialButton::is_same_function(&live, &stored));
            assert!(!SpecialButton::is_same_function(
                &button.send_key(MOUSE),
                &stored
            ));
        }
    }

    #[test]
    fn plates_and_battery_are_read() {
        let plate = |byte| parse_side_plate(&answer(get_side_plate(MOUSE), &[byte]));
        assert_eq!(plate(3), Some(SidePlate::Twelve));
        assert_eq!(plate(2), None);
        let battery = |level| parse_battery_percent(&answer(get_battery(MOUSE), &[0, level]));
        assert_eq!((battery(255), battery(128), battery(0)), (100, 50, 0));
    }
}
