use gpui::prelude::*;
use gpui::{Div, FontWeight, Rgba, SharedString, Window, div};

use super::{InstrumentStyle, caption, column, row};
use crate::theme::{palette, scaled};

pub fn card() -> Div {
    column()
        .gap(scaled(12.))
        .p(scaled(14.))
        .panel_corners()
        .bg(palette::panel_1())
        .outlined(palette::line_soft())
}

pub fn titled_card(title: &'static str) -> Div {
    card().child(caption(title))
}

pub fn divider() -> Div {
    div().flex_none().h(scaled(1.)).bg(palette::line_soft())
}

/// `None` is an unlit lamp.
pub fn status_led(color: Option<Rgba>) -> Div {
    let lamp = div().size(scaled(8.)).rounded_full();
    match color {
        Some(color) => lamp.bg(color),
        None => lamp.bg(palette::panel_2()).outlined(palette::line()),
    }
}

pub fn empty_panel(glyph: &'static str) -> Div {
    column()
        .centered()
        .gap(scaled(8.))
        .h(scaled(220.))
        .panel_corners()
        .outlined(palette::line())
        .border_dashed()
        .text_center()
        .text_scaled(12.5)
        .text_color(palette::mute())
        .child(div().monospace().text_scaled(22.).opacity(0.5).child(glyph))
}

pub fn bench_stage() -> Div {
    let mark = || {
        div()
            .absolute()
            .size(scaled(11.))
            .border_color(palette::line())
    };

    div()
        .relative()
        .pt(scaled(28.))
        .px(scaled(26.))
        .pb(scaled(24.))
        .rounded(scaled(8.))
        .bg(palette::panel_0())
        .outlined(palette::line_soft())
        .child(
            mark()
                .top(scaled(9.))
                .left(scaled(9.))
                .border_t_1()
                .border_l_1(),
        )
        .child(
            mark()
                .bottom(scaled(9.))
                .right(scaled(9.))
                .border_b_1()
                .border_r_1(),
        )
}

#[derive(IntoElement)]
pub struct Notice {
    pub glyph: &'static str,
    pub headline: &'static str,
    pub detail: SharedString,
}

impl RenderOnce for Notice {
    fn render(self, _window: &mut Window, _app_context: &mut gpui::App) -> impl IntoElement {
        row()
            .flex_none()
            .gap(scaled(12.))
            .padded(14., 11.)
            .mb(scaled(18.))
            .control_corners()
            .bg(palette::amber_wash())
            .border_l_3()
            .border_color(palette::amber())
            .text_scaled(12.5)
            .text_color(palette::amber())
            .child(div().monospace().text_scaled(15.).child(self.glyph))
            .child(
                div()
                    .flex()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette::amber_bright())
                            .child(self.headline),
                    )
                    .child(self.detail),
            )
    }
}
