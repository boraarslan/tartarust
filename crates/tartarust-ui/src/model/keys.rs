/// A physical input by position. Binds are stored under [`KeyId::evdev_name`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyId {
    /// Row-major index into the main block.
    Grid(u8),
    Thumb(ThumbDirection),
    Wheel(WheelDirection),
    Space,
    ThumbButton,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ThumbDirection {
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
    NorthWest,
}

impl ThumbDirection {
    pub fn label(self) -> &'static str {
        match self {
            ThumbDirection::North => "N",
            ThumbDirection::NorthEast => "NE",
            ThumbDirection::East => "E",
            ThumbDirection::SouthEast => "SE",
            ThumbDirection::South => "S",
            ThumbDirection::SouthWest => "SW",
            ThumbDirection::West => "W",
            ThumbDirection::NorthWest => "NW",
        }
    }

    pub fn is_diagonal(self) -> bool {
        matches!(
            self,
            ThumbDirection::NorthWest
                | ThumbDirection::NorthEast
                | ThumbDirection::SouthWest
                | ThumbDirection::SouthEast
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WheelDirection {
    Up,
    Down,
}

pub const GRID_KEY_COUNT: usize = 19;
pub const GRID_ROWS: [usize; 4] = [5, 5, 5, 4];

const GRID_LEGENDS: [&str; GRID_KEY_COUNT] = [
    "1", "2", "3", "4", "5", "TAB", "Q", "W", "E", "R", "CAPS", "A", "S", "D", "F", "SHIFT", "Z",
    "X", "C",
];

/// In the order of the bytes in an analog report, confirmed on hardware.
const GRID_KEY_NAMES: [&str; GRID_KEY_COUNT] = [
    "KEY_1",
    "KEY_2",
    "KEY_3",
    "KEY_4",
    "KEY_5",
    "KEY_TAB",
    "KEY_Q",
    "KEY_W",
    "KEY_E",
    "KEY_R",
    "KEY_CAPSLOCK",
    "KEY_A",
    "KEY_S",
    "KEY_D",
    "KEY_F",
    "KEY_LEFTSHIFT",
    "KEY_Z",
    "KEY_X",
    "KEY_C",
];

impl KeyId {
    /// The key the stock device emits here. `None` for the wheel, which reports a
    /// relative axis and cannot be bound.
    ///
    /// The keypad has no switches for the diagonals. Their names only stand for two directions
    /// pressed together, as in `DIAGONALS` of tartarust-daemon.
    pub fn evdev_name(self) -> Option<&'static str> {
        match self {
            KeyId::Grid(index) => Some(
                GRID_KEY_NAMES
                    .get(usize::from(index))
                    .copied()
                    .unwrap_or("KEY_UNKNOWN"),
            ),
            KeyId::Thumb(ThumbDirection::North) => Some("KEY_UP"),
            KeyId::Thumb(ThumbDirection::South) => Some("KEY_DOWN"),
            KeyId::Thumb(ThumbDirection::East) => Some("KEY_RIGHT"),
            KeyId::Thumb(ThumbDirection::West) => Some("KEY_LEFT"),
            KeyId::Thumb(ThumbDirection::NorthEast) => Some("KEY_PAGEUP"),
            KeyId::Thumb(ThumbDirection::NorthWest) => Some("KEY_HOME"),
            KeyId::Thumb(ThumbDirection::SouthEast) => Some("KEY_PAGEDOWN"),
            KeyId::Thumb(ThumbDirection::SouthWest) => Some("KEY_END"),
            KeyId::Wheel(_) => None,
            KeyId::Space => Some("KEY_SPACE"),
            KeyId::ThumbButton => Some("KEY_LEFTALT"),
        }
    }

    pub fn is_bindable(self) -> bool {
        self.evdev_name().is_some()
    }

    pub fn analog_keys() -> impl Iterator<Item = KeyId> {
        (0..GRID_KEY_COUNT as u8)
            .map(KeyId::Grid)
            .chain([KeyId::Space])
    }

    pub fn from_analog_name(name: &str) -> Option<KeyId> {
        Self::analog_keys().find(|key_id| key_id.evdev_name() == Some(name))
    }

    pub fn legend(self) -> &'static str {
        match self {
            KeyId::Grid(index) => GRID_LEGENDS.get(usize::from(index)).copied().unwrap_or("•"),
            KeyId::Thumb(direction) => direction.label(),
            KeyId::Wheel(WheelDirection::Up) => "▲",
            KeyId::Wheel(WheelDirection::Down) => "▼",
            KeyId::Space => "SPACE",
            KeyId::ThumbButton => "ALT",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analog_keys_are_the_grid_and_the_spacebar() {
        let keys: Vec<KeyId> = KeyId::analog_keys().collect();
        assert_eq!(keys.len(), 20);
        assert!(keys.contains(&KeyId::Space));
        assert!(keys.contains(&KeyId::Grid(18)));
        assert!(!keys.contains(&KeyId::ThumbButton));
    }

    #[test]
    fn every_analog_key_resolves_from_its_evdev_name() {
        for key_id in KeyId::analog_keys() {
            assert_eq!(
                KeyId::from_analog_name(key_id.evdev_name().unwrap()),
                Some(key_id)
            );
        }
        assert_eq!(KeyId::from_analog_name("KEY_LEFTALT"), None);
        assert_eq!(KeyId::from_analog_name(""), None);
    }
}
