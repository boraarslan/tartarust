//! Which control is pressed, on which device and how deep.

use std::collections::HashMap;
use std::sync::LazyLock;

use evdev::KeyCode;

use tartarust_protocol::control::{ControlId, RemappedDevice, ThumbDirection};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkKind {
    Keypad,
    NagaCable,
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

/// What the control types while nothing is bound to it.
pub fn own_key(control: ControlId) -> Option<KeyCode> {
    let name = control.factory_key()?;
    Some(name.parse().expect("evdev knows the name"))
}
