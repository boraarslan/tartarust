use gpui::prelude::*;
use gpui::{Div, Rgba, SharedString, div};

use super::{InstrumentStyle, column};
use crate::theme::{palette, scaled};

fn small_text(content: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .text_scaled(11.)
        .text_color(color)
        .child(content.into())
}

pub fn caption(content: impl Into<SharedString>) -> Div {
    div()
        .monospace()
        .text_scaled(10.)
        .text_color(palette::mute())
        .child(content.into().to_uppercase())
}

pub fn field_label(content: impl Into<SharedString>) -> Div {
    small_text(content, palette::dim())
}

pub fn note(content: impl Into<SharedString>) -> Div {
    small_text(content, palette::mute())
}

pub fn mono_note(content: impl Into<SharedString>) -> Div {
    note(content).monospace()
}

pub fn field_value(content: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .monospace()
        .text_scaled(13.)
        .text_color(color)
        .child(content.into())
}

pub fn labeled_field(label: &'static str, control: impl IntoElement) -> Div {
    column().child(caption(label).mb(scaled(7.))).child(control)
}
