use gpui::prelude::*;
use gpui::{Anchor, Context, Deferred, Div, Rgba, div};

use super::{Shell, messages};
use crate::elements::{
    Button, InstrumentStyle, ViewCallback, popup, popup_panel, row, spacer, status_led,
};
use crate::model::{AppState, Link};
use crate::store;
use crate::theme::{self, palette, scaled};

impl Shell {
    pub(super) fn app_menu(&self, state: &AppState, context: &Context<Self>) -> Deferred {
        let step = |element_id: &'static str, glyph: &'static str, change: f32| {
            Button::quiet(element_id, glyph).on_click(move |_, _, app_context| {
                theme::set_scale(theme::scale() + change, app_context);
            })
        };
        let scale = row()
            .gap(scaled(8.))
            .child(div().text_color(palette::dim()).child("UI"))
            .child(spacer())
            .child(step("ui-scale-down", "−", -theme::SCALE_STEP))
            .child(value(format!("{:.0}%", theme::scale() * 100.)))
            .child(step("ui-scale-up", "+", theme::SCALE_STEP));

        let is_offline = state.link == Link::Offline;
        let version = match (&state.link, &state.daemon_build) {
            (Link::Live | Link::BrokenConfig { .. }, Some(build)) => build.clone(),
            (Link::Sample, _) => "Sample data".into(),
            (Link::OutdatedDaemon { .. } | Link::OutdatedClient, _) => "Another version".into(),
            _ => "Not running".into(),
        };
        let restart = match (is_offline, state.restart_sets_edits_aside()) {
            (true, _) => "Start daemon",
            (false, true) => "Set edits aside and restart",
            (false, false) => "Restart daemon",
        };
        let daemon = row()
            .gap(scaled(8.))
            .child(status_led(lamp(&state.link)))
            .child(value(version))
            .child(spacer())
            .child(
                Button::quiet("daemon-restart", restart).on_click(context.callback(
                    |shell: &mut Self, window, context| {
                        shell.close_menu(window, context);
                        store::restart_daemon(&shell.store, context);
                    },
                )),
            );

        let failure = state.start_failure.clone().filter(|_| is_offline);
        let panel = popup_panel()
            .min_w(scaled(280.))
            .max_w(scaled(420.))
            .gap(scaled(10.))
            .p(scaled(10.))
            .child(scale)
            .child(daemon)
            .children(
                failure
                    .into_iter()
                    .chain(messages(state))
                    .map(|message| div().text_color(palette::amber()).child(message)),
            );
        let place = div().top(scaled(46.)).right(scaled(10.));
        popup(place, Anchor::TopRight, panel)
    }
}

fn lamp(link: &Link) -> Option<Rgba> {
    match link {
        Link::Live => Some(palette::live()),
        Link::BrokenConfig { .. } | Link::OutdatedDaemon { .. } | Link::OutdatedClient => {
            Some(palette::amber())
        }
        Link::Connecting | Link::Offline | Link::Sample => None,
    }
}

fn value(text: String) -> Div {
    div().monospace().text_color(palette::ink()).child(text)
}
