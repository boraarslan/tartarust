use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{ClickEvent, Context, Div, FontWeight, MouseButton, Stateful, Window, div};

use tartarust_ipc::KeypadPresence;

use super::{ChromeState, Shell, ShellMenu};
use crate::elements::{
    Button, InstrumentStyle, ViewCallback, glyph_button, option_list, option_row, row, spacer,
};
use crate::model::Link;
use crate::store;
use crate::theme::{palette, scaled};

const DOUBLE_PRESS: Duration = Duration::from_millis(400);

impl Shell {
    /// Doubles as the title bar, because the window has client-side decorations.
    pub(super) fn masthead(&self, chrome: &ChromeState, context: &Context<Self>) -> Div {
        row()
            .flex_none()
            .gap(scaled(18.))
            .h(scaled(54.))
            .pl(scaled(26.))
            .pr(scaled(14.))
            .border_b_1()
            .border_color(palette::line_soft())
            .bg(palette::masthead())
            .on_mouse_down(MouseButton::Left, context.callback(Self::press_masthead))
            .child(brand())
            .child(spacer())
            .child(link_status(chrome))
            .child(self.profile_controls(chrome, context))
            .child(window_controls())
    }

    /// Times double presses itself: the first press hands the pointer to the
    /// compositor's move loop, which can swallow a double click.
    fn press_masthead(&mut self, window: &mut Window, _context: &mut Context<Self>) {
        let pressed_at = Instant::now();
        let is_double_press = self
            .last_masthead_press
            .is_some_and(|previous| pressed_at.duration_since(previous) < DOUBLE_PRESS);

        if is_double_press {
            // Cleared, or a third quick press would toggle back.
            self.last_masthead_press = None;
            window.zoom_window();
        } else {
            self.last_masthead_press = Some(pressed_at);
            window.start_window_move();
        }
    }

    fn profile_controls(&self, chrome: &ChromeState, context: &Context<Self>) -> Div {
        let trigger = row()
            .id("profile-picker")
            .gap(scaled(6.))
            .padded(8., 3.)
            .control_corners()
            .outlined(palette::line())
            .bg(palette::panel_0())
            .monospace()
            .text_color(palette::ink())
            .hover(|style| style.bg(palette::panel_1()))
            .cursor_pointer()
            .on_click(context.callback(|shell: &mut Self, _, context| {
                shell.toggle_menu(ShellMenu::Profiles, context);
            }))
            .child(match chrome.active_profile {
                Some(_) => chrome.opened_profile.to_string(),
                None => "—".into(),
            })
            .child(div().text_scaled(9.).text_color(palette::dim()).child("▾"));

        row()
            .gap(scaled(8.))
            .text_scaled(12.)
            .text_color(palette::dim())
            .block_mouse_down()
            .child("Profile")
            .child(trigger)
            .when(chrome.unsaved, |controls| {
                controls
                    .child(
                        Button::primary("save-profile", "Save")
                            .padded(10., 4.)
                            .on_click(context.callback(|shell: &mut Self, _, context| {
                                store::save_changes(&shell.store, context);
                            })),
                    )
                    .child(
                        Button::quiet("discard-changes", "Discard")
                            .padded(10., 4.)
                            .on_click(context.callback(|shell: &mut Self, _, context| {
                                store::discard_changes(&shell.store, context);
                            })),
                    )
            })
    }

    pub(super) fn profile_menu(&self, chrome: &ChromeState, context: &Context<Self>) -> Div {
        let options = chrome
            .profile_names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let selected = *name == chrome.opened_profile;
                let profile_name = name.clone();
                option_row(("profile-option", index), name.to_string(), selected).on_click(
                    context.callback(move |shell: &mut Self, window, context| {
                        shell.close_menu(window, context);
                        store::switch_profile(&shell.store, profile_name.clone(), context);
                    }),
                )
            });

        option_list()
            .top(scaled(46.))
            .right(scaled(120.))
            .w(scaled(220.))
            .children(options)
    }
}

fn brand() -> Div {
    let name = div()
        .flex()
        .monospace()
        .text_scaled(13.5)
        .font_weight(FontWeight::BOLD)
        .text_color(palette::ink())
        .child("TARTA")
        .child(div().text_color(palette::rust()).child("RUST"));
    let subtitle = div()
        .monospace()
        .text_scaled(8.5)
        .text_color(palette::mute())
        .child("TARTARUS PRO · CONTROL SURFACE");

    row()
        .gap(scaled(11.))
        .child(
            div()
                .size(scaled(10.))
                .rounded(scaled(2.))
                .bg(palette::rust()),
        )
        .child(div().child(name).child(subtitle))
}

fn link_status(chrome: &ChromeState) -> Div {
    let status = match (&chrome.link, chrome.keypad) {
        (Link::Live | Link::Sample, KeypadPresence::Attached) => div()
            .text_color(palette::ink())
            .font_weight(FontWeight::SEMIBOLD)
            .child("LINK 1532:0244"),
        (Link::Live, KeypadPresence::KeyHeld) => div().child("DAEMON · RELEASE ALL KEYS"),
        (Link::Live | Link::Sample, _) => div().child("DAEMON · NO DEVICE"),
        _ => div().child("NO LINK"),
    };
    row()
        .gap(scaled(8.))
        .monospace()
        .text_scaled(10.)
        .text_color(palette::dim())
        .child(chrome.link_led())
        .child(status)
}

fn window_controls() -> Div {
    let control = |element_id: &'static str, glyph: &'static str| -> Stateful<Div> {
        glyph_button(element_id, glyph, palette::panel_1())
            .w(scaled(34.))
            .h(scaled(26.))
            .centered()
            .block_mouse_down()
    };

    row()
        .gap(scaled(2.))
        .child(
            control("window-minimize", "–")
                .on_click(|_: &ClickEvent, window, _| window.minimize_window()),
        )
        .child(
            control("window-maximize", "□")
                .on_click(|_: &ClickEvent, window, _| window.zoom_window()),
        )
        .child(
            control("window-close", "✕")
                .on_click(|_: &ClickEvent, window, _| window.remove_window()),
        )
}
