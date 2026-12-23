use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Div, Stateful, Window, div};

use crate::elements::{InstrumentStyle, column, row};
use crate::model::Rgb;
use crate::theme::{palette, scaled};

const PRESETS: [Rgb; 12] = [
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

#[derive(IntoElement)]
pub struct ColorPicker {
    /// Keeps the element ids of two pickers on one screen apart.
    slot: usize,
    color: Rgb,
    on_pick: ColorHandler,
}

impl ColorPicker {
    pub fn new(slot: usize, color: Rgb, on_pick: impl Fn(Rgb, &mut App) + 'static) -> Self {
        Self {
            slot,
            color,
            on_pick: Rc::new(on_pick),
        }
    }

    fn swatch(&self, index: usize, preset: Rgb) -> Stateful<Div> {
        let on_pick = self.on_pick.clone();
        let swatch = div()
            .id(("color-swatch", self.slot * PRESETS.len() + index))
            .flex_1()
            .h(scaled(44.))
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
        let hex_code = format!(
            "#{:02X}{:02X}{:02X}",
            self.color.red, self.color.green, self.color.blue
        );

        column()
            .gap(scaled(12.))
            .child(column().gap(scaled(SWATCH_GAP)).children(rows))
            .child(
                row()
                    .gap(scaled(12.))
                    .child(
                        div()
                            .size(scaled(42.))
                            .control_corners()
                            .bg(palette::from_device_color(self.color))
                            .outlined(palette::line()),
                    )
                    .child(
                        div()
                            .monospace()
                            .text_scaled(14.)
                            .text_color(palette::ink())
                            .child(hex_code),
                    ),
            )
    }
}
