use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, FontWeight, Rgba, div};
use gpui_component::input::Input;

use super::{Macros, OpenStep, PickTarget};
use crate::elements::{InstrumentStyle, ViewCallback, remove_button, row};
use crate::key_picker::key_trigger;
use crate::model::{MacroStep, key_label};
use crate::theme::{palette, scaled};

struct ChipStyle {
    line: Rgba,
    background: Rgba,
    text: Rgba,
    number_background: Rgba,
    number_text: Rgba,
    horizontal_padding: f32,
    vertical_padding: f32,
    text_size: f32,
}

impl ChipStyle {
    fn for_step(step: &MacroStep) -> Self {
        let release = Self {
            line: palette::line(),
            background: palette::panel_1(),
            text: palette::dim(),
            number_background: palette::panel_2(),
            number_text: palette::mute(),
            horizontal_padding: 10.,
            vertical_padding: 6.,
            text_size: 12.,
        };
        match step {
            MacroStep::Release { .. } => release,
            MacroStep::Press { .. } => Self {
                background: palette::panel_2(),
                text: palette::ink(),
                number_background: palette::rust_wash(),
                number_text: palette::rust(),
                ..release
            },
            MacroStep::Delay { .. } => Self {
                line: palette::amber_line(),
                background: palette::amber_wash(),
                text: palette::amber(),
                horizontal_padding: 9.,
                vertical_padding: 5.,
                text_size: 11.5,
                ..release
            },
        }
    }
}

impl Macros {
    pub(super) fn step_chip(
        &self,
        index: usize,
        step: &MacroStep,
        context: &Context<Self>,
    ) -> AnyElement {
        let style = ChipStyle::for_step(step);
        let is_open = [OpenStep::Key(index), OpenStep::Delay(index)]
            .map(Some)
            .contains(&self.open_step);
        let chip = row()
            .id(("macro-step", index))
            .relative()
            .gap(scaled(7.))
            .padded(style.horizontal_padding, style.vertical_padding)
            .control_corners()
            .bg(style.background)
            .outlined(if is_open { palette::rust() } else { style.line })
            .monospace()
            .text_scaled(style.text_size)
            .text_color(style.text)
            .cursor_pointer()
            .child(step_number(index, &style));
        let remove = remove_button(("macro-step-remove", index), "✕", 15.).on_click(
            context.callback(move |macros: &mut Self, window, context| {
                macros.remove_step(index, window, context);
            }),
        );

        let chip = match step {
            _ if !is_open => {
                let step = step.clone();
                chip.child(step_label(&step)).on_click(context.callback(
                    move |macros: &mut Self, window, context| {
                        macros.open_step_editor(index, &step, window, context);
                    },
                ))
            }
            MacroStep::Delay { .. } => chip.child(self.delay_field(&style)).child("ms"),
            MacroStep::Press { key_name } | MacroStep::Release { key_name } => chip
                .child(self.key_field(index, key_name, context))
                .children(self.picker_panel(PickTarget::ReplaceStep(index))),
        };
        chip.child(remove).into_any_element()
    }

    fn delay_field(&self, style: &ChipStyle) -> Div {
        div().w(scaled(64.)).child(
            Input::new(&self.delay_input)
                .appearance(false)
                .h(scaled(16.))
                .p_0()
                .text_scaled(style.text_size),
        )
    }

    fn key_field(&self, index: usize, key_name: &str, context: &Context<Self>) -> Div {
        div().flex_none().w(scaled(150.)).child(key_trigger(
            ("macro-step-key", index),
            Some(key_name),
            context.callback(move |macros: &mut Self, window, context| {
                macros.open_picker(PickTarget::ReplaceStep(index), window, context);
            }),
        ))
    }
}

fn step_number(index: usize, style: &ChipStyle) -> Div {
    div()
        .flex_none()
        .min_w(scaled(16.))
        .h(scaled(16.))
        .centered()
        .rounded(scaled(3.))
        .bg(style.number_background)
        .text_scaled(10.)
        .font_weight(FontWeight::BOLD)
        .text_color(style.number_text)
        .child((index + 1).to_string())
}

fn step_label(step: &MacroStep) -> String {
    match step {
        MacroStep::Press { key_name } | MacroStep::Release { key_name } => key_label(key_name),
        MacroStep::Delay { milliseconds } => format!("{milliseconds} ms"),
    }
}
