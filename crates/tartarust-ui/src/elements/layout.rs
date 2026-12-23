use gpui::prelude::*;
use gpui::{Div, div};

use super::InstrumentStyle;
use crate::theme::{palette, scaled};

pub fn row() -> Div {
    div().flex().items_center()
}

pub fn column() -> Div {
    div().flex().flex_col()
}

pub fn spacer() -> Div {
    div().flex_1()
}

pub fn screen_frame(instruction: &'static str) -> Div {
    column().relative().size_full().p(scaled(22.)).child(
        div()
            .pb(scaled(14.))
            .text_scaled(12.5)
            .text_color(palette::dim())
            .child(instruction),
    )
}
