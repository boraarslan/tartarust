mod masthead;
mod status_bar;

use std::collections::HashMap;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    AnyView, Context, Div, Entity, FontWeight, ScrollDelta, ScrollWheelEvent, Stateful, Window,
    div, px, transparent_black,
};

use crate::elements::{InstrumentStyle, ViewCallback, column, dismiss_layer, status_led};
use crate::model::{AppState, Layer};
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
    offline: bool,
    start_failure: Option<String>,
    device_connected: bool,
    unsaved: bool,
    profile_names: Vec<String>,
    active_profile: usize,
    daemon_version: Option<String>,
}

impl ChromeState {
    fn new(state: &AppState) -> Self {
        Self {
            offline: state.offline,
            start_failure: state.start_failure.clone().filter(|_| state.offline),
            device_connected: state.device.connected,
            unsaved: state.unsaved && !state.offline,
            profile_names: state
                .profiles
                .iter()
                .map(|profile| profile.name.clone())
                .collect(),
            active_profile: state.active_profile,
            daemon_version: state
                .status
                .as_ref()
                .map(|status| status.daemon_version.clone()),
        }
    }

    fn active_profile_name(&self) -> Option<&String> {
        self.profile_names.get(self.active_profile)
    }

    fn link_led(&self) -> Div {
        status_led((!self.offline).then(palette::live))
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
        // The calibration view polls the daemon for as long as it exists.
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
        event: &ScrollWheelEvent,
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
        let chrome = ChromeState::new(self.store.read(context));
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
            .capture_any_mouse_down(|_, window, _| window.blur())
            .on_scroll_wheel(context.listener(Self::zoom_on_scroll))
            .child(self.masthead(&chrome, context))
            .child(self.tab_rail(context))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .children(self.views.get(&self.screen).cloned()),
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
