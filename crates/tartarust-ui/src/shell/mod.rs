mod masthead;
mod status_bar;

use std::collections::HashMap;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    AnyView, Context, Div, Entity, FontWeight, ScrollDelta, ScrollEvent, Stateful, Window, div, px,
    transparent_black,
};
use tartarust_ipc::{KeypadPresence, ProfileName};

use crate::elements::{InstrumentStyle, Notice, ViewCallback, column, dismiss_layer, status_led};
use crate::model::{AppState, Layer, Link};
use crate::screens::Screen;
use crate::theme::{self, palette, scaled};

/// Trackpads report pixels, mice report lines. This is how many pixels count as a line.
const PIXELS_PER_SCROLL_LINE: f32 = 20.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShellMenu {
    Profiles,
    Daemon,
}

struct ChromeState {
    link: Link,
    start_failure: Option<String>,
    keypad: KeypadPresence,
    unsaved: bool,
    profile_names: Vec<ProfileName>,
    opened_profile: ProfileName,
    active_profile: Option<ProfileName>,
    daemon_build: Option<String>,
    /// What the user should know or do, the most recent first.
    messages: Vec<String>,
}

impl ChromeState {
    fn new(state: &AppState) -> Self {
        let is_live = state.is_editable();
        let refusal = state.refusal.iter().map(ToString::to_string);
        let problems = state.problems.iter().map(ToString::to_string);
        Self {
            link: state.link.clone(),
            start_failure: state
                .start_failure
                .clone()
                .filter(|_| state.link == Link::Offline),
            keypad: state.keypad.presence,
            unsaved: state.unsaved && is_live,
            profile_names: match state.has_settings() {
                true => state.config.tartarus.profiles.keys().cloned().collect(),
                false => Vec::new(),
            },
            opened_profile: state.opened_profile.clone(),
            active_profile: state.has_settings().then(|| state.active_profile.clone()),
            daemon_build: state.daemon_build.clone(),
            messages: refusal.chain(problems).filter(|_| is_live).collect(),
        }
    }

    fn link_led(&self) -> Div {
        status_led((self.link == Link::Live).then(palette::live))
    }
}

pub struct Shell {
    store: Entity<AppState>,
    screen: Screen,
    /// Created on the first visit, since most sessions never open every screen.
    views: HashMap<Screen, AnyView>,
    open_menu: Option<ShellMenu>,
    last_masthead_press: Option<Instant>,
}

impl Shell {
    pub fn new(store: Entity<AppState>, window: &mut Window, context: &mut Context<Self>) -> Self {
        context
            .observe(&store, |_, _, context| context.notify())
            .detach();

        // The headless harness cannot click, so it picks its start state here.
        let screen = std::env::var("TARTARUST_SCREEN")
            .ok()
            .and_then(|name| name.parse().ok())
            .unwrap_or(Screen::Customize);
        if std::env::var("TARTARUST_LAYER").as_deref() == Ok("hypershift") {
            store.update(context, |state, _| state.edit_layer = Layer::Hypershift);
        }

        let view = screen.create_view(store.clone(), window, context);
        Self {
            store,
            screen,
            views: HashMap::from([(screen, view)]),
            open_menu: None,
            last_masthead_press: None,
        }
    }

    fn open_screen(&mut self, screen: Screen, window: &mut Window, context: &mut Context<Self>) {
        // The daemon sends pressures for as long as the calibration view exists.
        if screen != Screen::Calibration {
            self.views.remove(&Screen::Calibration);
        }

        self.screen = screen;
        let store = &self.store;
        self.views
            .entry(screen)
            .or_insert_with(|| screen.create_view(store.clone(), window, context));
        context.notify();
    }

    fn toggle_menu(&mut self, menu: ShellMenu, context: &mut Context<Self>) {
        self.open_menu = (self.open_menu != Some(menu)).then_some(menu);
        context.notify();
    }

    fn close_menu(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        self.open_menu = None;
        context.notify();
    }

    fn zoom_on_scroll(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        context: &mut Context<Self>,
    ) {
        if !event.modifiers.control {
            return;
        }

        context.stop_propagation();
        let lines = match event.delta {
            ScrollDelta::Lines(delta) => delta.y,
            ScrollDelta::Pixels(delta) => delta.y / px(PIXELS_PER_SCROLL_LINE),
        };
        if lines != 0.0 {
            theme::set_scale(theme::scale() + lines.signum() * theme::SCALE_STEP, context);
        }
    }

    fn tab_rail(&self, context: &Context<Self>) -> Div {
        div()
            .flex_none()
            .flex()
            .items_end()
            .gap(scaled(4.))
            .pl(scaled(22.))
            .border_b_1()
            .border_color(palette::line_soft())
            .children(Screen::TABS.map(|screen| self.tab(screen, context)))
    }

    fn tab(&self, screen: Screen, context: &Context<Self>) -> Stateful<Div> {
        let (text_color, underline) = if screen == self.screen {
            (palette::ink(), palette::rust())
        } else {
            (palette::mute(), transparent_black().into())
        };
        div()
            .id(screen.label())
            .padded(14., 10.)
            .monospace()
            .text_scaled(11.)
            .font_weight(FontWeight::MEDIUM)
            .text_color(text_color)
            .border_b_2()
            .border_color(underline)
            .hover(|style| style.text_color(palette::ink()))
            .cursor_pointer()
            .on_click(context.callback(move |shell: &mut Self, window, context| {
                shell.open_screen(screen, window, context);
            }))
            .child(screen.label().to_uppercase())
    }
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let state = self.store.read(context);
        let chrome = ChromeState::new(state);
        let has_settings = state.has_settings();
        let notice = link_notice(state);
        let menu = self.open_menu.map(|menu| match menu {
            ShellMenu::Profiles => self.profile_menu(&chrome, context),
            ShellMenu::Daemon => self.daemon_menu(&chrome, context),
        });

        column()
            .relative()
            .size_full()
            .bg(palette::chassis())
            .font_family(theme::sans_font())
            .text_scaled(13.)
            .text_color(palette::ink())
            // In the capture phase, so a click on an input can focus it again afterwards.
            .capture_any_mouse_down(|_, window, app_context| window.blur(app_context))
            .on_scroll(context.listener(Self::zoom_on_scroll))
            .child(self.masthead(&chrome, context))
            .child(self.tab_rail(context))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .when(has_settings, |content| {
                        content.children(self.views.get(&self.screen).cloned())
                    })
                    .when_some(notice, |content, notice| {
                        content.child(
                            div()
                                .absolute()
                                .inset_0()
                                .occlude()
                                .bg(palette::scrim())
                                .child(
                                    div()
                                        .px(scaled(22.))
                                        .pt(scaled(22.))
                                        .bg(palette::chassis())
                                        .child(notice),
                                ),
                        )
                    }),
            )
            .child(self.status_bar(&chrome, context))
            .when_some(menu, |shell, menu| {
                shell
                    .child(dismiss_layer(
                        "shell-menu-dismiss",
                        context.callback(Self::close_menu),
                    ))
                    .child(menu)
            })
    }
}

/// Covers the screens while nothing can be edited.
fn link_notice(state: &AppState) -> Option<Notice> {
    let (headline, detail) = match &state.link {
        Link::Live | Link::Sample => return None,
        Link::Connecting => ("Connecting to the daemon", String::new()),
        Link::Offline if state.unsaved => (
            "The daemon does not run",
            " — start it from the menu at the bottom left. Edits that were not saved are lost."
                .into(),
        ),
        Link::Offline => (
            "The daemon does not run",
            " — start it from the menu at the bottom left.".into(),
        ),
        Link::BrokenConfig { line, reason } => {
            let place = line.map_or(String::new(), |line| format!("line {line}: "));
            (
                "The config file is broken",
                format!(" — {place}{reason}. Repair it, then restart the daemon."),
            )
        }
        Link::OutdatedDaemon => (
            "The running daemon is older than this app",
            " — restart it from the menu at the bottom left.".into(),
        ),
        Link::OutdatedClient => (
            "This app is older than the running daemon",
            " — close it and start it again.".into(),
        ),
    };
    Some(Notice {
        glyph: "○",
        headline,
        detail: detail.into(),
    })
}
