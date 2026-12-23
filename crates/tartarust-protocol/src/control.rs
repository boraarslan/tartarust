//! What a finger can press, named by its place and not by the key that it sends.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// The devices whose controls can be bound. Each has profiles of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemappedDevice {
    Tartarus,
    Naga,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ControlId {
    Grid(GridKey),
    ThumbButton,
    Thumb(ThumbDirection),
    Naga(NagaControl),
}

/// The left, right and wheel button, scrolling and the plate with two buttons are not here: they
/// share a USB interface with the pointer, which stays with the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NagaControl {
    DpiUp,
    DpiDown,
    ScrollMode,
    AiPrompt,
    /// Razer calls it the Hypershift button.
    RingFinger,
    /// Underneath the mouse.
    ProfileButton,
    TiltLeft,
    TiltRight,
    TwelvePlate(PlateKey),
    SixPlate(PlateKey),
}

/// A button of a side plate, by the number that is printed on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PlateKey(u8);

impl PlateKey {
    pub fn number(self) -> u8 {
        self.0
    }
}

/// One of the keys that report their pressure. The last one is the thumb's space key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GridKey(u8);

impl GridKey {
    const COUNT: u8 = 20;

    /// The keys are counted as in the pressure report.
    pub fn at(index: usize) -> Option<Self> {
        let index = u8::try_from(index).ok()?;
        (index < Self::COUNT).then_some(Self(index))
    }

    pub fn index(self) -> usize {
        usize::from(self.0)
    }

    pub fn all() -> impl Iterator<Item = Self> {
        (0..Self::COUNT).map(Self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ThumbDirection {
    Up,
    UpRight,
    Right,
    DownRight,
    Down,
    DownLeft,
    Left,
    UpLeft,
}

impl ThumbDirection {
    pub const DIAGONALS: [ThumbDirection; 4] = [
        ThumbDirection::UpRight,
        ThumbDirection::DownRight,
        ThumbDirection::DownLeft,
        ThumbDirection::UpLeft,
    ];

    /// The thumb pad has no switches for the diagonals. Each is two others pressed together.
    pub fn switches(self) -> Option<[ThumbDirection; 2]> {
        match self {
            ThumbDirection::UpRight => Some([ThumbDirection::Up, ThumbDirection::Right]),
            ThumbDirection::DownRight => Some([ThumbDirection::Down, ThumbDirection::Right]),
            ThumbDirection::DownLeft => Some([ThumbDirection::Down, ThumbDirection::Left]),
            ThumbDirection::UpLeft => Some([ThumbDirection::Up, ThumbDirection::Left]),
            ThumbDirection::Up
            | ThumbDirection::Right
            | ThumbDirection::Down
            | ThumbDirection::Left => None,
        }
    }
}

const fn grid(index: u8) -> ControlId {
    ControlId::Grid(GridKey(index))
}

const fn twelve_plate(number: u8) -> ControlId {
    ControlId::Naga(NagaControl::TwelvePlate(PlateKey(number)))
}

const fn six_plate(number: u8) -> ControlId {
    ControlId::Naga(NagaControl::SixPlate(PlateKey(number)))
}

/// Every control of the keypad, its text form, and the evdev name of the key that it sends by itself
/// (recorded with firmware v1.02). The diagonals send none of theirs, which only name them in binds.
#[rustfmt::skip]
const CONTROLS: [(ControlId, &str, &str); 29] = [
    (grid(0), "key-01", "KEY_1"),
    (grid(1), "key-02", "KEY_2"),
    (grid(2), "key-03", "KEY_3"),
    (grid(3), "key-04", "KEY_4"),
    (grid(4), "key-05", "KEY_5"),
    (grid(5), "key-06", "KEY_TAB"),
    (grid(6), "key-07", "KEY_Q"),
    (grid(7), "key-08", "KEY_W"),
    (grid(8), "key-09", "KEY_E"),
    (grid(9), "key-10", "KEY_R"),
    (grid(10), "key-11", "KEY_CAPSLOCK"),
    (grid(11), "key-12", "KEY_A"),
    (grid(12), "key-13", "KEY_S"),
    (grid(13), "key-14", "KEY_D"),
    (grid(14), "key-15", "KEY_F"),
    (grid(15), "key-16", "KEY_LEFTSHIFT"),
    (grid(16), "key-17", "KEY_Z"),
    (grid(17), "key-18", "KEY_X"),
    (grid(18), "key-19", "KEY_C"),
    (grid(19), "key-20", "KEY_SPACE"),
    (ControlId::ThumbButton, "thumb-button", "KEY_LEFTALT"),
    (ControlId::Thumb(ThumbDirection::Up), "thumb-up", "KEY_UP"),
    (ControlId::Thumb(ThumbDirection::UpRight), "thumb-up-right", "KEY_PAGEUP"),
    (ControlId::Thumb(ThumbDirection::Right), "thumb-right", "KEY_RIGHT"),
    (ControlId::Thumb(ThumbDirection::DownRight), "thumb-down-right", "KEY_PAGEDOWN"),
    (ControlId::Thumb(ThumbDirection::Down), "thumb-down", "KEY_DOWN"),
    (ControlId::Thumb(ThumbDirection::DownLeft), "thumb-down-left", "KEY_END"),
    (ControlId::Thumb(ThumbDirection::Left), "thumb-left", "KEY_LEFT"),
    (ControlId::Thumb(ThumbDirection::UpLeft), "thumb-up-left", "KEY_HOME"),
];

/// The same for the Naga V3 Pro (recorded with firmware 1.00.09). The first eight send no key: what
/// they do, the mouse does itself.
#[rustfmt::skip]
const NAGA_CONTROLS: [(ControlId, &str, Option<&str>); 26] = [
    (ControlId::Naga(NagaControl::DpiUp), "dpi-up", None),
    (ControlId::Naga(NagaControl::DpiDown), "dpi-down", None),
    (ControlId::Naga(NagaControl::ScrollMode), "scroll-mode", None),
    (ControlId::Naga(NagaControl::AiPrompt), "ai-prompt", None),
    (ControlId::Naga(NagaControl::RingFinger), "ring-finger", None),
    (ControlId::Naga(NagaControl::ProfileButton), "profile-button", None),
    (ControlId::Naga(NagaControl::TiltLeft), "tilt-left", None),
    (ControlId::Naga(NagaControl::TiltRight), "tilt-right", None),
    (twelve_plate(1), "plate12-01", Some("KEY_1")),
    (twelve_plate(2), "plate12-02", Some("KEY_2")),
    (twelve_plate(3), "plate12-03", Some("KEY_3")),
    (twelve_plate(4), "plate12-04", Some("KEY_4")),
    (twelve_plate(5), "plate12-05", Some("KEY_5")),
    (twelve_plate(6), "plate12-06", Some("KEY_6")),
    (twelve_plate(7), "plate12-07", Some("KEY_7")),
    (twelve_plate(8), "plate12-08", Some("KEY_8")),
    (twelve_plate(9), "plate12-09", Some("KEY_9")),
    (twelve_plate(10), "plate12-10", Some("KEY_0")),
    (twelve_plate(11), "plate12-11", Some("KEY_MINUS")),
    (twelve_plate(12), "plate12-12", Some("KEY_EQUAL")),
    (six_plate(1), "plate6-01", Some("KEY_1")),
    (six_plate(2), "plate6-02", Some("KEY_2")),
    (six_plate(3), "plate6-03", Some("KEY_3")),
    (six_plate(4), "plate6-04", Some("KEY_4")),
    (six_plate(5), "plate6-05", Some("KEY_5")),
    (six_plate(6), "plate6-06", Some("KEY_6")),
];

impl ControlId {
    pub fn all_of(device: RemappedDevice) -> impl Iterator<Item = Self> {
        rows()
            .map(|(control, _, _)| control)
            .filter(move |control| control.device() == device)
    }

    pub fn device(self) -> RemappedDevice {
        match self {
            ControlId::Grid(_) | ControlId::ThumbButton | ControlId::Thumb(_) => {
                RemappedDevice::Tartarus
            }
            ControlId::Naga(_) => RemappedDevice::Naga,
        }
    }

    /// The evdev name of the key that the control stands for while nothing is bound to it. `None` if
    /// the mouse does something else then.
    pub fn factory_key(self) -> Option<&'static str> {
        self.row().2
    }

    fn row(self) -> Row {
        rows()
            .find(|(control, _, _)| *control == self)
            .expect("the tables have every control")
    }
}

type Row = (ControlId, &'static str, Option<&'static str>);

fn rows() -> impl Iterator<Item = Row> {
    let keypad = CONTROLS.iter();
    keypad
        .map(|(control, name, key)| (*control, *name, Some(*key)))
        .chain(NAGA_CONTROLS)
}

impl fmt::Display for ControlId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.row().1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownControl(String);

impl fmt::Display for UnknownControl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "there is no control “{}”", self.0)
    }
}

impl std::error::Error for UnknownControl {}

impl FromStr for ControlId {
    type Err = UnknownControl;

    fn from_str(name: &str) -> Result<Self, UnknownControl> {
        rows()
            .find(|(_, own_name, _)| *own_name == name)
            .map(|(control, _, _)| control)
            .ok_or_else(|| UnknownControl(name.into()))
    }
}

impl Serialize for ControlId {
    fn serialize<Target: Serializer>(&self, target: Target) -> Result<Target::Ok, Target::Error> {
        target.collect_str(self)
    }
}

impl<'text> Deserialize<'text> for ControlId {
    fn deserialize<Source: Deserializer<'text>>(source: Source) -> Result<Self, Source::Error> {
        let name = String::deserialize(source)?;
        name.parse().map_err(de::Error::custom)
    }
}

impl fmt::Display for GridKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        ControlId::Grid(*self).fmt(formatter)
    }
}

impl Serialize for GridKey {
    fn serialize<Target: Serializer>(&self, target: Target) -> Result<Target::Ok, Target::Error> {
        target.collect_str(self)
    }
}

impl<'text> Deserialize<'text> for GridKey {
    fn deserialize<Source: Deserializer<'text>>(source: Source) -> Result<Self, Source::Error> {
        match ControlId::deserialize(source)? {
            ControlId::Grid(key) => Ok(key),
            other => Err(de::Error::custom(format!(
                "{other} does not report its pressure"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_controls_of_the_mouse_have_names_of_their_own() {
        let controls: Vec<ControlId> = ControlId::all_of(RemappedDevice::Naga).collect();
        let names: HashSet<String> = [RemappedDevice::Tartarus, RemappedDevice::Naga]
            .into_iter()
            .flat_map(ControlId::all_of)
            .map(|control| control.to_string())
            .collect();
        assert_eq!(names.len(), CONTROLS.len() + controls.len());
        for control in controls {
            assert_eq!(control.to_string().parse(), Ok(control));
            assert_eq!(control.device(), RemappedDevice::Naga);
            let is_on_plate = matches!(
                control,
                ControlId::Naga(NagaControl::TwelvePlate(_) | NagaControl::SixPlate(_))
            );
            assert_eq!(control.factory_key().is_some(), is_on_plate, "{control}");
        }
    }

    #[test]
    fn the_table_has_every_control_once() {
        let directions = ThumbDirection::DIAGONALS
            .into_iter()
            .flat_map(|diagonal| {
                [
                    Some(diagonal),
                    diagonal.switches().map(|switches| switches[0]),
                ]
            })
            .flatten()
            .chain([ThumbDirection::Left, ThumbDirection::Right])
            .map(ControlId::Thumb);
        let expected: HashSet<ControlId> = GridKey::all()
            .map(ControlId::Grid)
            .chain([ControlId::ThumbButton])
            .chain(directions)
            .collect();
        assert_eq!(
            ControlId::all_of(RemappedDevice::Tartarus).collect::<HashSet<_>>(),
            expected
        );
        assert_eq!(expected.len(), CONTROLS.len());
        for control in ControlId::all_of(RemappedDevice::Tartarus) {
            assert_eq!(control.to_string().parse(), Ok(control));
        }

        let names: HashSet<String> = ControlId::all_of(RemappedDevice::Tartarus)
            .map(|control| control.to_string())
            .collect();
        let keys: HashSet<&str> = ControlId::all_of(RemappedDevice::Tartarus)
            .filter_map(ControlId::factory_key)
            .collect();
        assert_eq!((names.len(), keys.len()), (CONTROLS.len(), CONTROLS.len()));
    }
}
