use crate::model::{Effect, Rgb, WaveDirection};

pub const FIRST_COLOR: Rgb = Rgb::new(0x44, 0xD6, 0x2C);
pub const SECOND_COLOR: Rgb = Rgb::new(0x00, 0xD4, 0xFF);

/// Columns in the device's LED row. Only the first 19 are keys.
pub const CUSTOM_FRAME_LENGTH: usize = 21;

pub const MEDIUM_SPEED: u8 = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EffectKind {
    Off,
    Static,
    Breathing,
    Spectrum,
    Wave,
    Reactive,
    Starlight,
    Custom,
}

impl EffectKind {
    pub const ALL: [EffectKind; 8] = [
        EffectKind::Off,
        EffectKind::Static,
        EffectKind::Breathing,
        EffectKind::Spectrum,
        EffectKind::Wave,
        EffectKind::Reactive,
        EffectKind::Starlight,
        EffectKind::Custom,
    ];

    pub fn from_effect(effect: &Effect) -> Self {
        match effect {
            Effect::None => EffectKind::Off,
            Effect::Static { .. } => EffectKind::Static,
            Effect::Breathing { .. } => EffectKind::Breathing,
            Effect::Spectrum => EffectKind::Spectrum,
            Effect::Wave { .. } => EffectKind::Wave,
            Effect::Reactive { .. } => EffectKind::Reactive,
            Effect::Starlight { .. } => EffectKind::Starlight,
            Effect::Custom { .. } => EffectKind::Custom,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            EffectKind::Off => "None",
            EffectKind::Static => "Static",
            EffectKind::Breathing => "Breathing",
            EffectKind::Spectrum => "Spectrum",
            EffectKind::Wave => "Wave",
            EffectKind::Reactive => "Reactive",
            EffectKind::Starlight => "Starlight",
            EffectKind::Custom => "Custom",
        }
    }

    pub fn default_effect(self) -> Effect {
        match self {
            EffectKind::Off => Effect::None,
            EffectKind::Static => Effect::Static { color: FIRST_COLOR },
            EffectKind::Breathing => Effect::Breathing {
                colors: vec![FIRST_COLOR],
            },
            EffectKind::Spectrum => Effect::Spectrum,
            EffectKind::Wave => Effect::Wave {
                direction: WaveDirection::Right,
            },
            EffectKind::Reactive => Effect::Reactive {
                speed: MEDIUM_SPEED,
                color: FIRST_COLOR,
            },
            EffectKind::Starlight => Effect::Starlight {
                speed: MEDIUM_SPEED,
                colors: vec![FIRST_COLOR],
            },
            EffectKind::Custom => Effect::Custom {
                frame: vec![FIRST_COLOR; CUSTOM_FRAME_LENGTH],
            },
        }
    }
}
