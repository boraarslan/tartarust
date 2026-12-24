use tartarust_ipc::EffectSpeed;

use crate::model::{Effect, Rgb, WaveDirection};
use crate::screens::Device;

pub const FIRST_COLOR: Rgb = Rgb::new(0x44, 0xD6, 0x2C);
pub const SECOND_COLOR: Rgb = Rgb::new(0x00, 0xD4, 0xFF);
/// A light that is off.
pub const DARK: Rgb = Rgb::new(0, 0, 0);

/// The keys 01 to 19, the wheel and the key 20.
const CUSTOM_FRAME_LENGTH: usize = 21;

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
    /// What the device can show.
    pub fn all_of(device: Device) -> &'static [EffectKind] {
        const ALL: [EffectKind; 8] = [
            EffectKind::Off,
            EffectKind::Static,
            EffectKind::Breathing,
            EffectKind::Spectrum,
            EffectKind::Wave,
            EffectKind::Reactive,
            EffectKind::Starlight,
            EffectKind::Custom,
        ];
        match device {
            Device::Tartarus => &ALL,
            Device::Naga => &ALL[..6],
            Device::Dock => &ALL[..5],
        }
    }

    pub fn from_effect(effect: &Effect) -> Self {
        match effect {
            Effect::None => EffectKind::Off,
            Effect::Static { .. } => EffectKind::Static,
            Effect::Breathing { .. } => EffectKind::Breathing,
            Effect::Spectrum { .. } => EffectKind::Spectrum,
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
                speed: EffectSpeed::default(),
            },
            EffectKind::Spectrum => Effect::default(),
            EffectKind::Wave => Effect::Wave {
                direction: WaveDirection::Right,
                speed: EffectSpeed::default(),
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

/// The colours that can be picked. `painted` is the light of a custom frame that is selected.
pub fn colors(effect: &Effect, painted: Option<usize>) -> Vec<Rgb> {
    match effect {
        Effect::Static { color } | Effect::Reactive { color, .. } => vec![*color],
        Effect::Breathing { colors, .. } | Effect::Starlight { colors, .. } => {
            colors.iter().copied().take(2).collect()
        }
        Effect::Custom { frame } => painted
            .map(|index| frame.get(index).copied().unwrap_or(DARK))
            .into_iter()
            .collect(),
        Effect::None | Effect::Spectrum { .. } | Effect::Wave { .. } => Vec::new(),
    }
}

/// `None` for effects that do not move, and for those that count a duration instead.
pub fn speed(effect: &Effect) -> Option<EffectSpeed> {
    match effect {
        Effect::Breathing { speed, .. }
        | Effect::Spectrum { speed }
        | Effect::Wave { speed, .. } => Some(*speed),
        Effect::None
        | Effect::Static { .. }
        | Effect::Reactive { .. }
        | Effect::Starlight { .. }
        | Effect::Custom { .. } => None,
    }
}

pub fn with_speed(mut effect: Effect, picked: EffectSpeed) -> Effect {
    if let Effect::Breathing { speed, .. }
    | Effect::Spectrum { speed }
    | Effect::Wave { speed, .. } = &mut effect
    {
        *speed = picked;
    }
    effect
}

/// The effect with another colour in place of the one that [`colors`] has at `slot`.
pub fn with_color(mut effect: Effect, slot: usize, picked: Rgb, painted: Option<usize>) -> Effect {
    match &mut effect {
        Effect::Static { color } | Effect::Reactive { color, .. } => *color = picked,
        Effect::Breathing { colors, .. } | Effect::Starlight { colors, .. } => {
            if let Some(color) = colors.get_mut(slot) {
                *color = picked;
            }
        }
        Effect::Custom { frame } => {
            if let Some(index) = painted {
                // What is missing at the end of a frame is off.
                let length = frame.len().max(CUSTOM_FRAME_LENGTH);
                frame.resize(length, DARK);
                frame[index] = picked;
            }
        }
        Effect::None | Effect::Spectrum { .. } | Effect::Wave { .. } => {}
    }
    effect
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgb = Rgb::new(255, 0, 0);

    #[test]
    fn a_picked_color_replaces_only_its_own() {
        let breathing = Effect::Breathing {
            colors: vec![FIRST_COLOR, SECOND_COLOR],
            speed: EffectSpeed::default(),
        };
        let changed = with_color(breathing, 1, RED, None);
        assert_eq!(colors(&changed, None), [FIRST_COLOR, RED]);

        let reactive = with_color(EffectKind::Reactive.default_effect(), 0, RED, None);
        let Effect::Reactive { speed, color } = reactive else {
            panic!("still the same effect");
        };
        assert_eq!((speed, color), (MEDIUM_SPEED, RED));
    }

    #[test]
    fn painting_a_key_fills_a_short_frame_with_dark_ones() {
        let short = Effect::Custom { frame: vec![RED] };
        assert!(colors(&short, None).is_empty(), "no key is selected");
        let painted = with_color(short, 0, SECOND_COLOR, Some(20));
        let Effect::Custom { frame } = &painted else {
            panic!("still the same effect");
        };
        assert_eq!(frame.len(), CUSTOM_FRAME_LENGTH);
        assert_eq!((frame[0], frame[1], frame[20]), (RED, DARK, SECOND_COLOR));
        assert_eq!(colors(&painted, Some(20)), [SECOND_COLOR]);
    }
}
