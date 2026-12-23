use gpui::prelude::*;
use gpui::{Div, SharedString, div};

use super::InstrumentStyle;
use crate::theme::palette;

pub fn caption(content: impl Into<SharedString>) -> Div {
    div()
        .monospace()
        .text_scaled(10.)
        .text_color(palette::mute())
        .child(content.into().to_uppercase())
}

pub fn field_label(content: impl Into<SharedString>) -> Div {
    div().text_color(palette::dim()).child(content.into())
}
