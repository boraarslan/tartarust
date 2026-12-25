use gpui::prelude::*;
use gpui::{
    Anchor, App, ClickEvent, Deferred, Div, ElementId, FontWeight, MouseButton, MouseDownEvent,
    Pixels, SharedString, Stateful, Window, anchored, deferred, div,
};

use super::{InstrumentStyle, column, row};
use crate::theme::{palette, scaled};

/// Paint order above the page, lowest first.
#[derive(Clone, Copy)]
pub enum PopupLayer {
    Dismiss,
    Menu,
}

/// Paints `content` after the rest of the window while its layout stays in place, so
/// neighbours cannot cover it.
pub fn floating(layer: PopupLayer, content: impl IntoElement) -> Deferred {
    deferred(content).with_priority(layer as usize)
}

pub fn dismiss_layer(
    element_id: impl Into<ElementId>,
    on_dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(element_id)
        .absolute()
        .inset_0()
        .on_mouse_down(MouseButton::Left, on_dismiss)
}

/// How far a popup stays away from the edges of the window.
const WINDOW_MARGIN: f32 = 8.;

/// The height that a popup can have in this window.
pub fn popup_height(window: &Window) -> Pixels {
    window.viewport_size().height - scaled(2. * WINDOW_MARGIN)
}

/// Hangs `panel` with its `corner` at `place`, which is only a position relative to the parent. A panel
/// that would leave the window moves back into it.
pub fn popup(place: Div, corner: Anchor, panel: impl IntoElement) -> Deferred {
    let anchored = anchored()
        .anchor(corner)
        .snap_to_window_with_margin(scaled(WINDOW_MARGIN))
        .child(panel);
    floating(PopupLayer::Menu, place.absolute().child(anchored))
}

/// Goes into a [`popup`]. It blocks mouse-down because [`dismiss_layer`] also covers the area below the
/// panel and would close it before a click inside completes.
pub fn popup_panel() -> Div {
    column().raised_panel().block_mouse_down()
}

pub fn option_list() -> Div {
    popup_panel().p(scaled(4.))
}

pub fn option_row(
    element_id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    div()
        .id(element_id)
        .padded(8., 5.)
        .control_corners()
        .monospace()
        .text_scaled(12.)
        .text_color(if selected {
            palette::rust()
        } else {
            palette::ink()
        })
        .hover(|style| style.bg(palette::panel_2()))
        .cursor_pointer()
        .child(label.into())
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuItemState {
    Enabled,
    Destructive,
    Disabled,
}

#[derive(IntoElement)]
pub struct MenuItem {
    element_id: ElementId,
    label: &'static str,
    state: MenuItemState,
    on_click: ClickHandler,
}

impl MenuItem {
    pub fn new(
        element_id: impl Into<ElementId>,
        label: &'static str,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            element_id: element_id.into(),
            label,
            state: MenuItemState::Enabled,
            on_click: Box::new(on_click),
        }
    }

    pub fn destructive(mut self) -> Self {
        self.state = MenuItemState::Destructive;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        if !enabled {
            self.state = MenuItemState::Disabled;
        }
        self
    }
}

impl RenderOnce for MenuItem {
    fn render(self, _window: &mut Window, _app_context: &mut App) -> impl IntoElement {
        let item = row()
            .id(self.element_id)
            .padded(10., 8.)
            .control_corners()
            .text_scaled(12.5)
            .font_weight(FontWeight::MEDIUM)
            .child(self.label);

        let (resting, hover_text, hover_background) = match self.state {
            MenuItemState::Disabled => return item.text_color(palette::mute()),
            MenuItemState::Enabled => (palette::dim(), palette::ink(), palette::panel_2()),
            MenuItemState::Destructive => (palette::red(), palette::red(), palette::red_wash()),
        };
        item.text_color(resting)
            .cursor_pointer()
            .hover(move |style| style.bg(hover_background).text_color(hover_text))
            .on_click(self.on_click)
    }
}
