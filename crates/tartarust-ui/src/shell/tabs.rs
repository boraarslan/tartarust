use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{ClickEvent, Context, Div, FontWeight, MouseButton, Rgba, Stateful, Window, div, svg};
use tartarust_ipc::{KeypadPresence, NagaPresence};

use super::{Shell, ShellMenu};
use crate::elements::{InstrumentStyle, ViewCallback, glyph_button, row, spacer, status_led};
use crate::model::AppState;
use crate::screens::{Device, Place};
use crate::theme::{palette, scaled};

const DOUBLE_PRESS: Duration = Duration::from_millis(400);

macro_rules! icon {
    ($shapes:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="black" stroke-width="1.3">"#,
            $shapes,
            "</svg>"
        )
    };
}

fn icon(device: Device) -> &'static str {
    match device {
        Device::Tartarus => icon!(
            r#"<rect x="2" y="4" width="13" height="16" rx="1.5"/><path d="M5 8h1M8.5 8h1M12 8h1M5 12h1M8.5 12h1M12 12h1M5 16h1M8.5 16h1M12 16h1"/><circle cx="19.5" cy="11" r="2.8"/><path d="M17 17.5h5"/>"#
        ),
        Device::Naga => icon!(
            r#"<path d="M10.8 2.5v7.5h2.4V2.5l5 1.8c1 3-.2 4 1.3 6 .8 6-2.5 11.2-7.5 11.2S4.5 17 5.5 11C6 8 5 6 6 4.3z"/>"#
        ),
        Device::Dock => icon!(
            r#"<path d="M12 1.5v4"/><rect x="5.5" y="5.5" width="13" height="17" rx="6.5"/><rect x="7.8" y="9.5" width="8.4" height="11" rx="4.2"/>"#
        ),
    }
}

/// `None` is a device that is not there.
fn lamp(state: &AppState, device: Device) -> Option<Rgba> {
    let (is_ready, is_near) = match device {
        Device::Tartarus => (
            state.keypad.presence == KeypadPresence::Attached,
            state.keypad.presence == KeypadPresence::KeyHeld,
        ),
        Device::Naga => (
            matches!(state.naga.presence, NagaPresence::Online { .. }),
            state.naga.presence == NagaPresence::Asleep,
        ),
        Device::Dock => (state.dock.is_some(), false),
    };
    match (state.is_editable(), is_ready, is_near) {
        (true, true, _) => Some(palette::live()),
        (true, _, true) => Some(palette::amber()),
        _ => None,
    }
}

impl Shell {
    /// Doubles as the title bar, because the window has client-side decorations.
    pub(super) fn tabs(&self, state: &AppState, context: &Context<Self>) -> Div {
        let mark = div()
            .size(scaled(10.))
            .rounded(scaled(2.))
            .bg(palette::rust());
        div()
            .flex_none()
            .flex()
            .h(scaled(46.))
            .bg(palette::masthead())
            .on_mouse_down(MouseButton::Left, context.callback(Self::press_header))
            .child(div().flex_none().w(scaled(46.)).centered().child(mark))
            .children(Device::ALL.map(|device| self.tab(device, state, context)))
            .child(spacer())
            .child(self.window_controls(context))
    }

    fn tab(&self, device: Device, state: &AppState, context: &Context<Self>) -> Stateful<Div> {
        let is_open = device == self.device;
        let battery = match device {
            Device::Naga => state.naga.mouse.as_ref(),
            Device::Tartarus | Device::Dock => None,
        };
        let battery = battery.and_then(|mouse| {
            let percent = mouse.battery_percent?;
            let charging = if mouse.is_charging { " ⚡" } else { "" };
            Some(format!("{percent}%{charging}"))
        });
        let place = Place {
            device,
            page: self.page_of(device),
        };
        let color = if is_open {
            palette::ink()
        } else {
            palette::mute()
        };

        row()
            .id(device.label())
            .flex_none()
            .gap(scaled(9.))
            .pl(scaled(16.))
            .pr(scaled(20.))
            .monospace()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color)
            .hover(|style| style.text_color(palette::ink()))
            .cursor_pointer()
            .block_mouse_down()
            .when(is_open, |tab| {
                tab.mt(scaled(5.))
                    .rounded_t(scaled(6.))
                    .bg(palette::panel_0())
            })
            .on_click(context.callback(move |shell: &mut Self, window, context| {
                shell.open(place, window, context);
            }))
            .child(
                svg()
                    .data(icon(device).as_bytes())
                    .size(scaled(22.))
                    .text_color(color),
            )
            .child(device.label())
            .child(status_led(lamp(state, device)))
            .children(battery.map(|battery| {
                div()
                    .text_scaled(10.)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette::dim())
                    .child(battery)
            }))
    }

    /// Times double presses itself: the first press hands the pointer to the
    /// compositor's move loop, which can swallow a double click.
    fn press_header(&mut self, window: &mut Window, _context: &mut Context<Self>) {
        let pressed_at = Instant::now();
        let is_double_press = self
            .last_header_press
            .is_some_and(|previous| pressed_at.duration_since(previous) < DOUBLE_PRESS);

        if is_double_press {
            // Cleared, or a third quick press would toggle back.
            self.last_header_press = None;
            window.zoom_window();
        } else {
            self.last_header_press = Some(pressed_at);
            window.start_window_move();
        }
    }

    fn window_controls(&self, context: &Context<Self>) -> Div {
        let control = |element_id: &'static str, glyph: &'static str| -> Stateful<Div> {
            glyph_button(element_id, glyph, palette::panel_1())
                .w(scaled(34.))
                .h(scaled(30.))
                .centered()
                .text_scaled(13.)
                .block_mouse_down()
        };

        row()
            .flex_none()
            .pr(scaled(6.))
            .child(control("app-menu", "☰").on_click(context.callback(
                |shell: &mut Self, _, context| shell.toggle_menu(ShellMenu::App, context),
            )))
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
}
