use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, Rgba, div, linear_color_stop, linear_gradient, relative};

use super::key_edit::KeyEdit;
use super::threshold::Threshold;
use super::{Calibration, travel};
use crate::elements::{
    Button, InstrumentStyle, SliderAccent, ViewCallback, card, column, divider, empty_panel,
    field_label, row, spacer, switch_row,
};
use crate::key_picker::{anchored_key_picker, key_trigger};
use crate::theme::{palette, scaled};

impl Calibration {
    pub(super) fn panel(&self, context: &Context<Self>) -> Div {
        let Some(edit) = self.shown_edit(context) else {
            return empty_panel("Select keys, or drag across them");
        };
        let name = match &self.selected[..] {
            [key] => format!("{:02}", key.index() + 1),
            keys => format!("{} KEYS", keys.len()),
        };
        let is_single = self.selected.len() == 1;
        let button =
            |element_id: &'static str, label: &'static str| Button::quiet(element_id, label);

        let head = row()
            .gap(scaled(10.))
            .min_h(scaled(32.))
            .child(
                div()
                    .padded(11., 3.5)
                    .control_corners()
                    .bg(palette::vertical_gradient(
                        palette::panel_2(),
                        palette::panel_1(),
                    ))
                    .outlined(palette::line())
                    .monospace()
                    .text_scaled(15.)
                    .font_weight(FontWeight::BOLD)
                    .child(name),
            )
            .child(spacer())
            .child(
                button("calibration-all", "Select all")
                    .on_click(context.callback(Self::select_all)),
            )
            .child(
                button("calibration-none", "Clear")
                    .on_click(context.callback(Self::clear_selection)),
            );

        let second_step = switch_row(
            "calibration-dual-step",
            "Dual-step",
            edit.second_step,
            context.listener(|calibration, enabled: &bool, _, context| {
                calibration.set_second_step(*enabled, context);
            }),
        );
        let footer = row()
            .child(
                button(
                    "calibration-reset",
                    if is_single { "Reset key" } else { "Reset keys" },
                )
                .on_click(context.callback(Self::reset_selected)),
            )
            .child(spacer())
            .child(
                button("calibration-reset-all", "Reset all")
                    .on_click(context.callback(Self::reset_all)),
            );

        card()
            .child(head)
            .child(self.meter(&edit))
            .child(divider())
            .child(
                self.controls
                    .get(Threshold::Actuation)
                    .row(Threshold::Actuation),
            )
            .child(
                self.controls
                    .get(Threshold::Release)
                    .row(Threshold::Release),
            )
            .child(divider())
            .child(second_step)
            .when(edit.second_step, |panel| {
                let threshold = Threshold::SecondActuation;
                let second_point = self.controls.get(threshold).row(threshold);
                panel
                    .child(second_point.accent(SliderAccent::Drift))
                    .child(self.second_key(&edit, context))
            })
            .child(divider())
            .child(footer)
    }

    /// How deep the selected keys are pressed now, with the thresholds.
    fn meter(&self, edit: &KeyEdit) -> Div {
        let pressures = self.selected.iter().map(|key| self.animation.level(*key));
        let pressure = pressures.max().unwrap_or(0);
        let fraction = |pressure: u8| relative(f32::from(pressure) / 255.);
        let mark = |pressure: u8, color: Rgba| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(fraction(pressure))
                .w(scaled(2.5))
                .bg(color)
        };

        let bar = div()
            .flex_1()
            .relative()
            .h(scaled(24.))
            .control_corners()
            .bg(palette::panel_0())
            .outlined(palette::line())
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(fraction(pressure))
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(palette::live_deep(), 0.),
                        linear_color_stop(palette::live(), 1.),
                    )),
            )
            .child(mark(edit.release, palette::dim()))
            .child(mark(edit.actuation, palette::rust()))
            .when(edit.second_step, |bar| {
                bar.child(mark(edit.second_point, palette::amber()))
            });
        row()
            .gap(scaled(9.))
            .child(bar)
            .child(
                div()
                    .flex_none()
                    .w(scaled(24.))
                    .monospace()
                    .text_right()
                    .child(format!("{:.1}", travel::to_millimetres(pressure))),
            )
            .child(div().flex_none().text_color(palette::mute()).child("mm"))
    }

    fn second_key(&self, edit: &KeyEdit, context: &Context<Self>) -> Div {
        let trigger = key_trigger(
            "calibration-second-key",
            Some(edit.second_key),
            "Choose a key",
            context.callback(Self::toggle_picker),
        );
        column()
            .relative()
            .gap(scaled(5.))
            .child(field_label("Second key"))
            .child(trigger)
            .when(self.is_picker_open, |field| {
                field.child(anchored_key_picker(&self.picker, 58.))
            })
    }
}
