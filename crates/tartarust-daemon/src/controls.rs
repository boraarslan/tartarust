//! Which control is pressed, on which device and how deep.

use std::collections::HashMap;
use std::sync::LazyLock;

use evdev::KeyCode;

use tartarust_ipc::MouseLink;
use tartarust_protocol::control::{ControlId, NagaControl, RemappedDevice, ThumbDirection};
use tartarust_protocol::naga::{SidePlate, SpecialButton};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkKind {
    Keypad,
    Mouse(MouseLink),
}

/// A grid key can do something else when it is pressed deeper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    First,
    Second,
}

/// Everything that can be held on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HoldKey {
    pub link: LinkKind,
    pub control: ControlId,
    pub stage: Stage,
}

impl HoldKey {
    pub fn keypad(control: ControlId) -> Self {
        HoldKey {
            link: LinkKind::Keypad,
            control,
            stage: Stage::First,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlEvent {
    pub key: HoldKey,
    pub is_down: bool,
}

/// The control of the keypad that sends `code`.
pub fn keypad_control(code: KeyCode) -> Option<ControlId> {
    static CONTROLS: LazyLock<HashMap<KeyCode, ControlId>> = LazyLock::new(|| {
        let is_sent = |control: &ControlId| match control {
            ControlId::Thumb(direction) => !ThumbDirection::DIAGONALS.contains(direction),
            _ => true,
        };
        ControlId::all_of(RemappedDevice::Tartarus)
            .filter(is_sent)
            .filter_map(|control| Some((own_key(control)?, control)))
            .collect()
    });
    CONTROLS.get(&code).copied()
}

/// The control of the mouse that sends `code`. Both side plates send the same keys.
pub fn naga_control(code: KeyCode, side_plate: Option<SidePlate>) -> Option<ControlId> {
    let special = SpecialButton::all().find(|button| special_key(*button) == code);
    if let Some(button) = special {
        return Some(ControlId::Naga(button.control()));
    }

    let is_fitted = |control: &ControlId| {
        matches!(
            (control, side_plate),
            (
                ControlId::Naga(NagaControl::TwelvePlate(_)),
                Some(SidePlate::Twelve)
            ) | (
                ControlId::Naga(NagaControl::SixPlate(_)),
                Some(SidePlate::Six)
            )
        )
    };
    ControlId::all_of(RemappedDevice::Naga)
        .filter(is_fitted)
        .find(|control| own_key(*control) == Some(code))
}

/// What a special button sends while something is bound to it.
pub fn special_key(button: SpecialButton) -> KeyCode {
    button.key_name().parse().expect("evdev knows the name")
}

/// What the control types while nothing is bound to it.
pub fn own_key(control: ControlId) -> Option<KeyCode> {
    let name = control.factory_key()?;
    Some(name.parse().expect("evdev knows the name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_of_the_side_plate_depends_on_the_plate() {
        let control = |code, plate| naga_control(code, plate).map(|control| control.to_string());
        let name = |name: &str| Some(name.to_string());
        let (six, twelve) = (Some(SidePlate::Six), Some(SidePlate::Twelve));
        assert_eq!(control(KeyCode::KEY_1, twelve), name("plate12-01"));
        assert_eq!(control(KeyCode::KEY_1, six), name("plate6-01"));
        assert_eq!(control(KeyCode::KEY_EQUAL, twelve), name("plate12-12"));
        assert_eq!(control(KeyCode::KEY_EQUAL, six), None);
        for plate in [None, Some(SidePlate::None), Some(SidePlate::Two)] {
            assert_eq!(control(KeyCode::KEY_1, plate), None);
            assert_eq!(control(KeyCode::KEY_F13, plate), name("dpi-up"));
            assert_eq!(control(KeyCode::KEY_F20, plate), name("tilt-right"));
        }
    }
}
