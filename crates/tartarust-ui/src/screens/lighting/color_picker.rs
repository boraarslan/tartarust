use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Div, Entity, Stateful, Window, div};
use gpui_component::input::{Input, InputState};

use crate::elements::{InstrumentStyle, column, row};
use crate::model::Rgb;
use crate::theme::{palette, scaled};

pub const PRESETS: [Rgb; 12] = [
    Rgb::new(0x44, 0xD6, 0x2C),
    Rgb::new(0xFF, 0xFF, 0xFF),
    Rgb::new(0x00, 0xD4, 0xFF),
    Rgb::new(0x00, 0x80, 0xFF),
    Rgb::new(0x00, 0x40, 0xFF),
    Rgb::new(0x80, 0x00, 0xFF),
    Rgb::new(0xD6, 0x00, 0xFF),
    Rgb::new(0xFF, 0x00, 0x80),
    Rgb::new(0xFF, 0x22, 0x22),
    Rgb::new(0xFF, 0x88, 0x00),
    Rgb::new(0xF5, 0xB9, 0x42),
    Rgb::new(0x00, 0xFF, 0xA0),
];
const COLUMNS: usize = 6;
const SWATCH_GAP: f32 = 7.0;

type ColorHandler = Rc<dyn Fn(Rgb, &mut App)>;

pub fn hex_code(color: Rgb) -> String {
    format!("#{:02X}{:02X}{:02X}", color.red, color.green, color.blue)
}

/// `#44D62C`, also without the number sign.
pub fn parse_hex_code(text: &str) -> Option<Rgb> {
    let digits = text.trim().trim_start_matches('#');
    let is_hex = digits.chars().all(|digit| digit.is_ascii_hexdigit());
    if digits.len() != 6 || !is_hex {
        return None;
    }

    let [_, red, green, blue] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
    Some(Rgb::new(red, green, blue))
}

#[derive(IntoElement)]
pub struct ColorPicker {
    /// Keeps the element ids of two pickers on one screen apart.
    slot: usize,
    color: Rgb,
    /// The colour as text, for one that is not a preset.
    field: Entity<InputState>,
    on_pick: ColorHandler,
}

impl ColorPicker {
    pub fn new(
        slot: usize,
        color: Rgb,
        field: Entity<InputState>,
        on_pick: impl Fn(Rgb, &mut App) + 'static,
    ) -> Self {
        Self {
            slot,
            color,
            field,
            on_pick: Rc::new(on_pick),
        }
    }

    fn swatch(&self, index: usize, preset: Rgb) -> Stateful<Div> {
        let on_pick = self.on_pick.clone();
        let swatch = div()
            .id(("color-swatch", self.slot * PRESETS.len() + index))
            .flex_1()
            .h(scaled(36.))
            .control_corners()
            .bg(palette::from_device_color(preset))
            .cursor_pointer()
            .on_click(move |_, _, app_context| on_pick(preset, app_context));

        if preset == self.color {
            swatch.border_2().border_color(palette::rust())
        } else {
            swatch
                .outlined(palette::line())
                .hover(|style| style.border_color(palette::mute()))
        }
    }
}

impl RenderOnce for ColorPicker {
    fn render(self, _window: &mut Window, _app_context: &mut App) -> impl IntoElement {
        let rows = PRESETS
            .chunks(COLUMNS)
            .enumerate()
            .map(|(row_index, presets)| {
                let first_index = row_index * COLUMNS;
                div().flex().gap(scaled(SWATCH_GAP)).children(
                    presets.iter().enumerate().map(|(column_index, &preset)| {
                        self.swatch(first_index + column_index, preset)
                    }),
                )
            });
        let sample = div()
            .flex_none()
            .w(scaled(42.))
            .h(scaled(32.))
            .control_corners()
            .bg(palette::from_device_color(self.color))
            .outlined(palette::line());
        let field = div()
            .w(scaled(100.))
            .monospace()
            .child(Input::new(&self.field).h(scaled(32.)).text_scaled(12.));

        column()
            .gap(scaled(9.))
            .child(column().gap(scaled(SWATCH_GAP)).children(rows))
            .child(row().gap(scaled(9.)).child(sample).child(field))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_color_survives_as_text() {
        for color in PRESETS {
            assert_eq!(parse_hex_code(&hex_code(color)), Some(color));
        }
        assert_eq!(parse_hex_code(" 0080ff "), Some(Rgb::new(0x00, 0x80, 0xFF)));
        for text in ["", "#", "#12345", "#1234567", "#12345g", "+12345", "€€"] {
            assert_eq!(parse_hex_code(text), None, "{text}");
        }
    }
}
