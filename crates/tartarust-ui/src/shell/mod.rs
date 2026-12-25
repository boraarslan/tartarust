mod app_menu;
mod rail;
mod tabs;

use std::collections::HashMap;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{AnyView, Context, Entity, ScrollDelta, ScrollEvent, Window, div, px};
use tartarust_ipc::KeypadPresence;

use crate::elements::{InstrumentStyle, Notice, ViewCallback, column, dismiss_layer};
use crate::model::{AppState, Layer, Link};
use crate::screens::{Device, Page, Place};
use crate::theme::{self, palette, scaled};

/// Trackpads report pixels, mice report lines. This is how many pixels count as a line.
const PIXELS_PER_SCROLL_LINE: f32 = 20.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShellMenu {
    Profiles,
    App,
}

pub struct Shell {
    store: Entity<AppState>,
    device: Device,
    /// The page that each device had open last.
    pages: HashMap<Device, Page>,
    /// Created on the first visit, since most sessions never open every page.
    views: HashMap<Place, AnyView>,
    open_menu: Option<ShellMenu>,
    /// Discard was pressed, but reaches further than the open device.
    is_asking_to_discard: bool,
    last_header_press: Option<Instant>,
}

impl Shell {
    pub fn new(store: Entity<AppState>, window: &mut Window, context: &mut Context<Self>) -> Self {
        context
            .observe(&store, |_, _, context| context.notify())
            .detach();

        let mut shell = Self {
            store,
            device: Device::Tartarus,
            pages: HashMap::new(),
            views: HashMap::new(),
            open_menu: None,
            is_asking_to_discard: false,
            last_header_press: None,
        };
        // The headless harness cannot click, so it picks its start state here.
        let place = std::env::var("TARTARUST_SCREEN").ok();
        let place = place.and_then(|name| name.parse().ok()).unwrap_or(Place {
            device: Device::Tartarus,
            page: Page::Customize,
        });
        shell.open(place, window, context);
        if std::env::var("TARTARUST_LAYER").as_deref() == Ok("hypershift") {
            let store = shell.store.clone();
            store.update(context, |state, _| state.edit_layer = Layer::Hypershift);
        }
        shell
    }

    fn page_of(&self, device: Device) -> Page {
        let opened = self.pages.get(&device).copied();
        opened.unwrap_or(device.pages()[0])
    }

    fn open(&mut self, place: Place, window: &mut Window, context: &mut Context<Self>) {
        // The daemon sends pressures for as long as the calibration view exists.
        if place.page != Page::Calibration {
            self.views
                .retain(|place, _| place.page != Page::Calibration);
        }
        if place.device != self.device {
            self.store
                .update(context, |state, _| state.edit_layer = Layer::Base);
        }

        self.device = place.device;
        self.pages.insert(place.device, place.page);
        self.open_menu = None;
        self.is_asking_to_discard = false;
        if !self.views.contains_key(&place)
            && let Some(view) = place.create_view(self.store.clone(), window, context)
        {
            self.views.insert(place, view);
        }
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
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let state = self.store.read(context);
        let has_settings = state.has_settings();
        let notice = link_notice(state);
        let menu = self.open_menu.and_then(|menu| match menu {
            ShellMenu::Profiles => self.profile_menu(state, context),
            ShellMenu::App => Some(self.app_menu(state, context)),
        });
        let place = Place {
            device: self.device,
            page: self.page_of(self.device),
        };

        column()
            .relative()
            .size_full()
            .bg(palette::chassis())
            .font_family(theme::sans_font())
            .text_scaled(12.)
            .text_color(palette::ink())
            // In the capture phase, so a click on an input can focus it again afterwards.
            .capture_any_mouse_down(|_, window, app_context| window.blur(app_context))
            .on_scroll(context.listener(Self::zoom_on_scroll))
            .child(self.tabs(state, context))
            .child(self.rail(state, context))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .when(has_settings, |content| {
                        content.children(self.views.get(&place).cloned())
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
                                        .px(scaled(16.))
                                        .pt(scaled(16.))
                                        .bg(palette::chassis())
                                        .child(notice),
                                ),
                        )
                    }),
            )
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

/// What the user should know or do, the most recent first.
fn messages(state: &AppState) -> Vec<String> {
    if !state.is_editable() {
        return Vec::new();
    }
    let held = (state.keypad.presence == KeypadPresence::KeyHeld)
        .then(|| "release all keys of the keypad, so that the driver can take it over".into());
    let refusal = state.refusal.iter().map(ToString::to_string);
    let problems = state.problems.iter().map(ToString::to_string);
    refusal.chain(held).chain(problems).collect()
}

/// Covers the pages while nothing can be edited.
fn link_notice(state: &AppState) -> Option<Notice> {
    let (headline, detail) = match &state.link {
        Link::Live | Link::Sample => return None,
        Link::Connecting => ("Connecting to the daemon", String::new()),
        Link::Offline => (
            "The daemon does not run",
            " — start it from the ☰ menu.".into(),
        ),
        Link::BrokenConfig { line, reason } => {
            let place = line.map_or(String::new(), |line| format!("line {line}: "));
            (
                "The config file is broken",
                format!(" — {place}{reason}. Repair it, then restart the daemon."),
            )
        }
        Link::OutdatedDaemon { keeps_edits } => (
            "The running daemon is older than this app",
            match keeps_edits {
                true => " — restart it from the ☰ menu.",
                false => " — restart it from the ☰ menu. Edits that were not saved are lost.",
            }
            .into(),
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
