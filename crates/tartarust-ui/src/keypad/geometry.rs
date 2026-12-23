use crate::model::{GRID_KEY_COUNT, KeyId, ThumbDirection, WheelDirection};

pub const CAP_SIZE: f32 = 48.0;
pub const CAP_GAP: f32 = 8.0;
pub const CAP_RADIUS: f32 = 4.0;

pub const CLUSTER_GAP: f32 = 24.0;
pub const CLUSTER_ROW_GAP: f32 = CAP_GAP * 1.6;
pub const THUMB_PAD_SIZE: f32 = CAP_SIZE * 2.71;
pub const DIRECTION_CAP_SIZE: f32 = CAP_SIZE * 0.74;
pub const HUB_WIDTH: f32 = THUMB_PAD_SIZE - 2.0 * DIRECTION_CAP_SIZE - 6.0;
pub const HUB_HEIGHT: f32 = 22.0;
pub const WHEEL_WIDTH: f32 = THUMB_PAD_SIZE * 0.54;
pub const WHEEL_HEIGHT: f32 = CAP_SIZE * 0.65;
pub const THUMB_BUTTON_SIZE: f32 = DIRECTION_CAP_SIZE * 1.5;

/// Left and top of each cap, in percent of the pad.
pub const THUMB_PAD_LAYOUT: [(ThumbDirection, f32, f32); 8] = [
    (ThumbDirection::NorthWest, 4.76, 4.76),
    (ThumbDirection::North, 36.31, 0.0),
    (ThumbDirection::NorthEast, 67.86, 4.76),
    (ThumbDirection::West, 0.0, 36.31),
    (ThumbDirection::East, 72.62, 36.31),
    (ThumbDirection::SouthWest, 4.76, 67.86),
    (ThumbDirection::South, 36.31, 72.62),
    (ThumbDirection::SouthEast, 67.86, 67.86),
];

pub const INPUT_COUNT: usize = 31;

pub fn input_index(key_id: KeyId) -> usize {
    match key_id {
        KeyId::Grid(index) => usize::from(index),
        KeyId::Thumb(direction) => GRID_KEY_COUNT + direction as usize,
        KeyId::Wheel(WheelDirection::Up) => 27,
        KeyId::Wheel(WheelDirection::Down) => 28,
        KeyId::Space => 29,
        KeyId::ThumbButton => 30,
    }
}

pub fn cap_width(key_id: KeyId) -> f32 {
    if key_id == KeyId::Space {
        THUMB_PAD_SIZE
    } else {
        CAP_SIZE
    }
}
