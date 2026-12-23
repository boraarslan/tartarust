use gpui::prelude::*;
use gpui::{ClickEvent, Context, Div, Stateful, div};

use super::{ChromeState, Shell, ShellMenu};
use crate::elements::{
    Button, InstrumentStyle, ViewCallback, glyph_button, popup_panel, row, spacer, status_led,
};
use crate::model::Link;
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
            .child(match chrome.link {
                Link::Connecting => "CONNECTING",
                Link::Live => "DAEMON LIVE",
                Link::BrokenConfig { .. } => "CONFIG BROKEN",
                Link::Offline => "OFFLINE",
                Link::OutdatedDaemon | Link::OutdatedClient => "VERSION MISMATCH",
                Link::Sample => "SAMPLE DATA",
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
            .when_some(chrome.active_profile.as_ref(), |status_bar, name| {
                status_bar.child(format!("PROFILE · {name}"))
            })
            .when_some(chrome.messages.first(), |status_bar, message| {
                status_bar.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(palette::amber())
                        .child(message.clone()),
                )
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
        let is_offline = chrome.link == Link::Offline;
        let version = match (&chrome.link, &chrome.daemon_build) {
            (Link::Live | Link::BrokenConfig { .. }, Some(build)) => {
                format!("tartarust-daemon v{build}")
            }
            (Link::OutdatedDaemon | Link::OutdatedClient, _) => {
                "tartarust-daemon (another version)".to_string()
            }
            _ => "daemon not running".to_string(),
        };
        let restart_label = match (is_offline, chrome.unsaved) {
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
                    .text_color(if is_offline {
                        palette::dim()
                    } else {
                        palette::ink()
                    })
                    .child(version),
            )
            .children(
                chrome
                    .start_failure
                    .iter()
                    .chain(&chrome.messages)
                    .map(|message| {
                        div()
                            .text_scaled(11.)
                            .text_color(palette::amber())
                            .child(message.clone())
                    }),
            )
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
