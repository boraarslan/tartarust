use gpui::prelude::*;
use gpui::{ClickEvent, Context, Div, Stateful, div};

use super::{ChromeState, Shell, ShellMenu};
use crate::elements::{
    Button, InstrumentStyle, ViewCallback, glyph_button, popup_panel, row, spacer, status_led,
};
use crate::store;
use crate::theme::{self, palette, scaled};

impl Shell {
    pub(super) fn status_bar(&self, chrome: &ChromeState, context: &Context<Self>) -> Div {
        let daemon_status = row()
            .id("daemon-status")
            .gap(scaled(6.))
            .px(scaled(5.))
            .control_corners()
            .hover(|style| style.bg(palette::panel_1()).text_color(palette::ink()))
            .cursor_pointer()
            .on_click(context.callback(|shell: &mut Self, _, context| {
                shell.toggle_menu(ShellMenu::Daemon, context);
            }))
            .child(chrome.link_led())
            .child(if chrome.offline {
                "OFFLINE — MOCK DATA"
            } else {
                "DAEMON LIVE"
            });

        row()
            .flex_none()
            .gap(scaled(16.))
            .h(scaled(28.))
            .px(scaled(14.))
            .border_t_1()
            .border_color(palette::line_soft())
            .monospace()
            .text_scaled(10.)
            .text_color(palette::dim())
            .child(daemon_status)
            .when_some(chrome.active_profile_name(), |status_bar, name| {
                status_bar.child(format!("PROFILE · {name}"))
            })
            .child(spacer())
            .when(chrome.unsaved, |status_bar| {
                status_bar.child(
                    row()
                        .gap(scaled(6.))
                        .text_color(palette::amber())
                        .child(status_led(Some(palette::amber())))
                        .child("UNSAVED SESSION"),
                )
            })
            .child(scale_stepper())
            .child(concat!("V", env!("CARGO_PKG_VERSION")))
    }

    pub(super) fn daemon_menu(&self, chrome: &ChromeState, context: &Context<Self>) -> Div {
        let version = match (&chrome.daemon_version, chrome.offline) {
            (_, true) => "daemon not running".to_string(),
            (Some(version), false) => format!("tartarust-daemon v{version}"),
            (None, false) => "tartarust-daemon (version unknown)".to_string(),
        };
        let restart_label = match (chrome.offline, chrome.unsaved) {
            (true, _) => "Start daemon",
            (false, true) => "Discard edits and restart",
            (false, false) => "Restart daemon",
        };

        popup_panel()
            .bottom(scaled(34.))
            .left(scaled(10.))
            .w(scaled(240.))
            .gap(scaled(8.))
            .p(scaled(10.))
            .child(
                div()
                    .monospace()
                    .text_scaled(11.)
                    .text_color(if chrome.offline {
                        palette::dim()
                    } else {
                        palette::ink()
                    })
                    .child(version),
            )
            .when_some(chrome.start_failure.clone(), |menu, failure| {
                menu.child(
                    div()
                        .text_scaled(11.)
                        .text_color(palette::amber())
                        .child(failure),
                )
            })
            .child(
                Button::quiet("daemon-restart", restart_label)
                    .flex()
                    .justify_center()
                    .on_click(context.callback(|shell: &mut Self, window, context| {
                        shell.close_menu(window, context);
                        store::restart_daemon(&shell.store, context);
                    })),
            )
    }
}

fn scale_stepper() -> Div {
    let step = |element_id: &'static str, glyph: &'static str, change: f32| -> Stateful<Div> {
        glyph_button(element_id, glyph, palette::panel_1())
            .px(scaled(5.))
            .on_click(move |_: &ClickEvent, _, app_context| {
                theme::set_scale(theme::scale() + change, app_context)
            })
    };
    row()
        .gap(scaled(4.))
        .child(step("ui-scale-down", "–", -theme::SCALE_STEP))
        .child(format!("UI {:.0}%", theme::scale() * 100.))
        .child(step("ui-scale-up", "+", theme::SCALE_STEP))
}
