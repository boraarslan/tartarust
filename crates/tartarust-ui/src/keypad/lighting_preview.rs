use gpui::{Rgba, rgb};

use super::geometry::{INPUT_COUNT, input_index};
use crate::model::{Effect, KeyId, LightingState, Rgb};
use crate::theme::palette;

const UNLIT: Rgb = Rgb::new(0x0E, 0x0F, 0x10);
/// The custom frame only covers the main block.
const NOT_IN_FRAME: Rgb = Rgb::new(0x10, 0x14, 0x18);
const RANDOM_PREVIEW: Rgb = Rgb::new(0x44, 0xD6, 0x2C);

const SPECTRUM_SATURATION: f32 = 0.9;
const BRIGHT_LUMINANCE: f32 = 100.0;

#[derive(Clone, Copy)]
pub struct LitFace {
    pub background: Rgba,
    pub legend: Rgba,
}

impl LitFace {
    pub fn new(lighting: &LightingState, key_id: KeyId) -> Self {
        let color = preview_color(lighting, key_id);
        Self {
            background: palette::from_device_color(color),
            legend: legend_on(color),
        }
    }
}

/// Dark on a bright cap, light on a dark one, so the legend stays readable at any
/// colour and brightness.
fn legend_on(background: Rgb) -> Rgba {
    if luminance(background) >= BRIGHT_LUMINANCE {
        rgb(0x0A0B0C)
    } else {
        rgb(0xD9D6CF)
    }
}

/// Rec. 601, from 0 to 255.
fn luminance(color: Rgb) -> f32 {
    0.299 * f32::from(color.red) + 0.587 * f32::from(color.green) + 0.114 * f32::from(color.blue)
}

fn preview_color(lighting: &LightingState, key_id: KeyId) -> Rgb {
    let brightness = f32::from(lighting.brightness) / 255.0;
    let dimmed = |color: Rgb| {
        let channel = |value: u8| (f32::from(value) * brightness) as u8;
        Rgb::new(
            channel(color.red),
            channel(color.green),
            channel(color.blue),
        )
    };

    match &lighting.effect {
        Effect::None => UNLIT,
        Effect::Static { color } | Effect::Reactive { color, .. } => dimmed(*color),
        Effect::Breathing { colors } | Effect::Starlight { colors, .. } => {
            dimmed(colors.first().copied().unwrap_or(RANDOM_PREVIEW))
        }
        Effect::Custom { frame } => match key_id {
            KeyId::Grid(index) => frame
                .get(usize::from(index))
                .copied()
                .map_or(NOT_IN_FRAME, dimmed),
            _ => NOT_IN_FRAME,
        },
        Effect::Spectrum | Effect::Wave { .. } => {
            let hue_degrees = spectrum_position(key_id) / INPUT_COUNT as f32 * 360.0;
            let lightness = (50.0 * brightness).max(8.0).floor() / 100.0;
            color_from_hsl(hue_degrees.round(), SPECTRUM_SATURATION, lightness)
        }
    }
}

/// The thumbpad's caps sit close together, so they share a narrow band of hues.
fn spectrum_position(key_id: KeyId) -> f32 {
    match key_id {
        KeyId::Thumb(direction) => 19.0 + direction as u8 as f32 * 0.4,
        _ => input_index(key_id) as f32,
    }
}

/// Saturation and lightness go from 0 to 1.
fn color_from_hsl(hue_degrees: f32, saturation: f32, lightness: f32) -> Rgb {
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let sector = hue_degrees.rem_euclid(360.0) / 60.0;
    let secondary = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
    let (red, green, blue) = match sector as u32 {
        0 => (chroma, secondary, 0.0),
        1 => (secondary, chroma, 0.0),
        2 => (0.0, chroma, secondary),
        3 => (0.0, secondary, chroma),
        4 => (secondary, 0.0, chroma),
        _ => (chroma, 0.0, secondary),
    };

    let offset = lightness - chroma / 2.0;
    let channel = |value: f32| ((value + offset) * 255.0).round() as u8;
    Rgb::new(channel(red), channel(green), channel(blue))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK_LEGEND: u32 = 0x0A0B0C;
    const LIGHT_LEGEND: u32 = 0xD9D6CF;

    fn lighting(effect: Effect, brightness: u8) -> LightingState {
        LightingState { effect, brightness }
    }

    #[test]
    fn dark_caps_get_a_light_legend() {
        let green = Effect::Static {
            color: RANDOM_PREVIEW,
        };
        for state in [
            lighting(Effect::None, 255),
            lighting(Effect::Custom { frame: Vec::new() }, 255),
            lighting(green, 0),
            lighting(Effect::Spectrum, 0),
        ] {
            let face = LitFace::new(&state, KeyId::Space);
            assert_eq!(face.legend, rgb(LIGHT_LEGEND), "{state:?}");
        }
    }

    #[test]
    fn a_static_color_is_dimmed_by_the_brightness() {
        let green = Effect::Static {
            color: RANDOM_PREVIEW,
        };
        let face = LitFace::new(&lighting(green, 192), KeyId::Grid(0));
        assert_eq!(face.background, rgb(0x33A121));
        assert_eq!(face.legend, rgb(DARK_LEGEND));
    }

    #[test]
    fn the_legend_follows_luminance_and_not_lightness() {
        let green = color_from_hsl(120.0, 0.9, 0.5);
        let blue = color_from_hsl(240.0, 0.9, 0.5);
        assert_eq!(legend_on(green), rgb(DARK_LEGEND));
        assert_eq!(legend_on(blue), rgb(LIGHT_LEGEND));
    }

    #[test]
    fn hsl_primaries_convert_exactly() {
        assert_eq!(color_from_hsl(0.0, 1.0, 0.5), Rgb::new(255, 0, 0));
        assert_eq!(color_from_hsl(120.0, 1.0, 0.5), Rgb::new(0, 255, 0));
        assert_eq!(color_from_hsl(240.0, 1.0, 0.5), Rgb::new(0, 0, 255));
    }
}
