use gpui::prelude::*;
use gpui::{Div, div};

use crate::theme::scaled;

const SIDE_PANEL_WIDTH: f32 = 345.0;

pub fn row() -> Div {
    div().flex().items_center()
}

pub fn column() -> Div {
    div().flex().flex_col()
}

pub fn spacer() -> Div {
    div().flex_1()
}

/// The drawing of the device on the left and one panel on the right, always in the same place.
pub fn page(bench: impl IntoElement, panel: impl IntoElement) -> Div {
    page_frame()
        .child(div().flex_1().min_w_0().h_full().child(bench))
        .child(
            div()
                .id("side-panel")
                .flex_none()
                .w(scaled(SIDE_PANEL_WIDTH))
                .max_h_full()
                .overflow_y_scroll()
                .child(panel),
        )
}

/// Drawings next to each other in the middle of a bench.
pub fn stage() -> Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .gap(scaled(30.))
        .p(scaled(20.))
}

pub fn page_frame() -> Div {
    div()
        .relative()
        .size_full()
        .flex()
        .items_start()
        .gap(scaled(16.))
        .p(scaled(16.))
}
