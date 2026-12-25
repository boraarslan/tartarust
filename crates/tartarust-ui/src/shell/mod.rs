mod app_menu;
mod rail;
mod tabs;

use std::collections::HashMap;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, FocusHandle, KeyBinding, ScrollDelta, ScrollEvent, Window, actions, div,
    px,
};
use tartarust_ipc::KeypadPresence;

use crate::elements::{InstrumentStyle, Notice, ViewCallback, column, dismiss_layer, popup_height};
use crate::model::{AppState, Layer, Link};
use crate::screens::{Device, OpenPage, Page, Place};
use crate::store;
use crate::theme::{self, palette, scaled};

actions!(tartarust, [Dismiss, Confirm, Save]);

/// Text fields handle Escape and Enter first and then pass them on.
pub fn bind_keys(app_context: &mut App) {
    app_context.bind_keys([
        KeyBinding::new("escape", Dismiss, None),
        KeyBinding::new("enter", Confirm, None),
        KeyBinding::new("ctrl-s", Save, None),
    ]);
}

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
    views: HashMap<Place, OpenPage>,
    open_menu: Option<ShellMenu>,
    /// Discard was pressed, but reaches further than the open device.
    is_asking_to_discard: bool,
    last_header_press: Option<Instant>,
    /// Has the focus while no field has it, because keys go nowhere without one.
    focus: FocusHandle,
}

impl Shell {
    pub fn new(store: Entity<AppState>, window: &mut Window, context: &mut Context<Self>) -> Self {
        context
            .observe(&store, |_, _, context| context.notify())
            .detach();
        let focus = context.focus_handle();
        window.focus(&focus, context);
        // The field of a popup goes with it.
        context
            .on_focus_lost(window, |shell: &mut Self, window, context| {
                window.focus(&shell.focus, context);
            })
            .detach();

        let mut shell = Self {
            store,
            device: Device::Tartarus,
            pages: HashMap::new(),
            views: HashMap::new(),
            open_menu: None,
            is_asking_to_discard: false,
            last_header_press: None,
            focus,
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

    fn open_page(&self) -> Option<&OpenPage> {
        self.views.get(&Place {
            device: self.device,
            page: self.page_of(self.device),
        })
    }

    fn on_dismiss(&mut self, _: &Dismiss, window: &mut Window, context: &mut Context<Self>) {
        let has_closed_menu = self.open_menu.take().is_some();
        let has_kept_edits = std::mem::take(&mut self.is_asking_to_discard);
        if !has_closed_menu
            && !has_kept_edits
            && let Some(page) = self.open_page()
        {
            (page.dismiss)(window, context);
        }
        window.focus(&self.focus, context);
        context.notify();
    }

    fn on_confirm(&mut self, _: &Confirm, window: &mut Window, context: &mut Context<Self>) {
        if let Some(page) = self.open_page() {
            (page.confirm)(window, context);
        }
    }

    /// A field applies its text when the focus leaves it, which the next frame tells it.
    fn on_save(&mut self, _: &Save, window: &mut Window, context: &mut Context<Self>) {
        window.focus(&self.focus, context);
        context.on_next_frame(window, |_, window, context| {
            context.on_next_frame(window, |shell, _, context| {
                let state = shell.store.read(context);
                if state.is_editable() && !state.unsaved.is_empty() {
                    store::save_changes(&shell.store, context);
                }
            });
        });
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
    fn render(&mut self, window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let state = self.store.read(context);
        let has_settings = state.has_settings();
        let notice = link_notice(state);
        let menu = self.open_menu.and_then(|menu| match menu {
            ShellMenu::Profiles => self.profile_menu(state, popup_height(window), context),
            ShellMenu::App => Some(self.app_menu(state, context)),
        });
        let focus = self.focus.clone();

        column()
            .relative()
            .size_full()
            .bg(palette::chassis())
            .font_family(theme::sans_font())
            .text_scaled(12.)
            .text_color(palette::ink())
            // In the capture phase, so a click on an input can focus it again afterwards.
            .capture_any_mouse_down(move |_, window, app_context| {
                window.focus(&focus, app_context);
            })
            .track_focus(&self.focus)
            .on_action(context.listener(Self::on_dismiss))
            .on_action(context.listener(Self::on_confirm))
            .on_action(context.listener(Self::on_save))
            .on_scroll(context.listener(Self::zoom_on_scroll))
            .child(self.tabs(state, context))
            .child(self.rail(state, context))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .when(has_settings, |content| {
                        content.children(self.open_page().map(|page| page.view.clone()))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::PageView;
    use gpui::{TestAppContext, VisualTestContext};
    use gpui_component::Root;
    use gpui_component::input::{Input, InputEvent, InputState};
    use tartarust_ipc::{Edit, RemappedDevice};

    /// Applies its text when the focus leaves it, as the fields of the real pages do.
    struct FieldPage {
        store: Entity<AppState>,
        field: Entity<InputState>,
    }

    impl FieldPage {
        fn new(store: Entity<AppState>, window: &mut Window, context: &mut Context<Self>) -> Self {
            let field = context.new(|context| InputState::new(window, context).default_value("1"));
            context
                .subscribe(&field, |page, field, event: &InputEvent, context| {
                    let brightness = field.read(context).value().parse().unwrap();
                    if matches!(event, InputEvent::Blur) && brightness != 1 {
                        let state = page.store.read(context);
                        let profile = &state.view(RemappedDevice::Tartarus).opened_profile;
                        let edit = Edit::SetBrightness {
                            profile: profile.clone(),
                            brightness,
                        };
                        store::edit(&page.store, edit, context);
                    }
                })
                .detach();
            field.update(context, |field, context| field.focus(window, context));
            FieldPage { store, field }
        }
    }

    impl PageView for FieldPage {
        fn dismiss(&mut self, window: &mut Window, context: &mut Context<Self>) {
            self.field.update(context, |field, context| {
                field.set_value("1", window, context);
            });
        }
    }

    impl Render for FieldPage {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Input::new(&self.field)
        }
    }

    /// Shows a page with a field that has the focus.
    fn open_shell(
        context: &mut TestAppContext,
    ) -> (Entity<AppState>, Entity<Shell>, &mut VisualTestContext) {
        context.update(|app_context| {
            gpui_component::init(app_context);
            theme::init(app_context);
            bind_keys(app_context);
        });
        let store = context.new(|_| AppState::sample());
        let mut shell = None;
        let (_, context) = context.add_window_view(|window, context| {
            let opened = context.new(|context| {
                let mut shell = Shell::new(store.clone(), window, context);
                let page = context.new(|context| FieldPage::new(store.clone(), window, context));
                let place = Place {
                    device: shell.device,
                    page: shell.page_of(shell.device),
                };
                shell.views.insert(place, OpenPage::new(page));
                shell
            });
            shell = Some(opened.clone());
            Root::new(opened, window, context)
        });
        // Without this, no field hears that it has lost the focus.
        context.update(|window, _| window.activate_window());
        context.run_until_parked();
        (store, shell.unwrap(), context)
    }

    fn brightness(store: &Entity<AppState>, context: &mut VisualTestContext) -> u8 {
        store.read_with(context, |state, _| state.profile().lighting.brightness)
    }

    #[gpui::test]
    fn escape_closes_a_menu_and_then_gives_a_field_its_text_back(context: &mut TestAppContext) {
        let (store, shell, context) = open_shell(context);
        let before = brightness(&store, context);
        context.simulate_input("7");
        shell.update(context, |shell, context| {
            shell.toggle_menu(ShellMenu::App, context);
        });
        context.simulate_keystrokes("escape");
        assert!(shell.read_with(context, |shell, _| shell.open_menu.is_none()));

        let (store, _, context) = open_shell(context);
        context.simulate_input("7");
        context.simulate_keystrokes("escape");
        context.run_until_parked();
        assert_eq!(brightness(&store, context), before);
        assert!(store.read_with(context, |state, _| state.unsaved.is_empty()));
    }

    #[gpui::test]
    fn a_save_with_the_keyboard_includes_the_open_field(context: &mut TestAppContext) {
        let (store, _, context) = open_shell(context);
        context.simulate_input("7");
        context.simulate_keystrokes("ctrl-s");
        while context.update(|window, app_context| window.simulate_next_frame(app_context)) > 0 {
            context.run_until_parked();
        }
        assert!([17, 71].contains(&brightness(&store, context)));
        assert!(
            store.read_with(context, |state, _| state.unsaved.is_empty()),
            "the save came before the edit"
        );
    }
}
