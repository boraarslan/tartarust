use tartarust_ipc::{ControlId, GridKey};

/// A physical input as the keypad on the screens has it.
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

impl KeyId {
    /// `None` for the wheel, which reports a relative axis and cannot be bound.
    pub fn control(self) -> Option<ControlId> {
        let direction = match self {
            KeyId::Grid(_) | KeyId::Space => return self.grid_key().map(ControlId::Grid),
            KeyId::ThumbButton => return Some(ControlId::ThumbButton),
            KeyId::Wheel(_) => return None,
            KeyId::Thumb(direction) => direction,
        };
        Some(ControlId::Thumb(match direction {
            ThumbDirection::North => tartarust_ipc::ThumbDirection::Up,
            ThumbDirection::NorthEast => tartarust_ipc::ThumbDirection::UpRight,
            ThumbDirection::East => tartarust_ipc::ThumbDirection::Right,
            ThumbDirection::SouthEast => tartarust_ipc::ThumbDirection::DownRight,
            ThumbDirection::South => tartarust_ipc::ThumbDirection::Down,
            ThumbDirection::SouthWest => tartarust_ipc::ThumbDirection::DownLeft,
            ThumbDirection::West => tartarust_ipc::ThumbDirection::Left,
            ThumbDirection::NorthWest => tartarust_ipc::ThumbDirection::UpLeft,
        }))
    }

    pub fn is_bindable(self) -> bool {
        self.control().is_some()
    }

    /// Only for the keys that report their pressure.
    pub fn grid_key(self) -> Option<GridKey> {
        match self {
            KeyId::Grid(index) => GridKey::at(index.into()),
            KeyId::Space => GridKey::at(GRID_KEY_COUNT),
            KeyId::ThumbButton | KeyId::Thumb(_) | KeyId::Wheel(_) => None,
        }
    }

    pub fn from_grid_key(key: GridKey) -> Self {
        match key.index() {
            GRID_KEY_COUNT => KeyId::Space,
            index => KeyId::Grid(index as u8),
        }
    }

    pub fn analog_keys() -> impl Iterator<Item = KeyId> {
        GridKey::all().map(KeyId::from_grid_key)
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
    use std::collections::BTreeSet;
    use tartarust_ipc::RemappedDevice;

    #[test]
    fn analog_keys_are_the_grid_and_the_spacebar() {
        let keys: Vec<KeyId> = KeyId::analog_keys().collect();
        assert_eq!(keys.len(), 20);
        assert!(keys.contains(&KeyId::Space));
        assert!(keys.contains(&KeyId::Grid(18)));
        assert!(!keys.contains(&KeyId::ThumbButton));
    }

    #[test]
    fn every_control_has_one_place() {
        for key in GridKey::all() {
            assert_eq!(KeyId::from_grid_key(key).grid_key(), Some(key));
        }
        let directions = [
            ThumbDirection::North,
            ThumbDirection::NorthEast,
            ThumbDirection::East,
            ThumbDirection::SouthEast,
            ThumbDirection::South,
            ThumbDirection::SouthWest,
            ThumbDirection::West,
            ThumbDirection::NorthWest,
        ];
        let places: BTreeSet<ControlId> = KeyId::analog_keys()
            .chain(directions.map(KeyId::Thumb))
            .chain([KeyId::ThumbButton])
            .filter_map(KeyId::control)
            .collect();
        assert_eq!(
            places,
            ControlId::all_of(RemappedDevice::Tartarus).collect()
        );
    }
}
