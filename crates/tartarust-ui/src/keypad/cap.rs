use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Rgba, SharedString, Stateful, Window, div, linear_color_stop, linear_gradient,
};

use super::geometry::{
    CAP_RADIUS, CAP_SIZE, DIRECTION_CAP_SIZE, THUMB_BUTTON_SIZE, THUMB_PAD_SIZE,
};
use super::lighting_preview::LitFace;
use crate::elements::{InstrumentStyle, column};
use crate::model::{KeyId, Layer};
use crate::theme::{palette, scaled};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CapPhase {
    Pressed,
    /// Fires for every movement over the cap while the button is held.
    Dragged,
    Released,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CapPointer {
    pub key_id: KeyId,
    pub phase: CapPhase,
    pub shift: bool,
}

pub type SelectHandler = Rc<dyn Fn(KeyId, Layer, &mut Window, &mut App)>;
pub type PointerHandler = Rc<dyn Fn(CapPointer, &mut Window, &mut App)>;

/// How a board reports the pointer. A host that tracks drags works out clicks itself.
#[derive(Clone, Default)]
pub enum CapInteraction {
    #[default]
    None,
    Select(SelectHandler),
    Track(PointerHandler),
}

#[derive(Clone, Copy, PartialEq)]
pub enum CapShape {
    Grid,
    /// Placed in percent of the thumbpad's size.
    Direction {
        left_percent: f32,
        top_percent: f32,
    },
    Bar,
    Disc,
}

pub enum CapFace {
    Bound {
        /// Empty when the legend already says what the key does.
        function: String,
        disabled: bool,
    },
    Lit(LitFace),
    Plain,
}

#[derive(IntoElement)]
pub struct Cap {
    pub element_id: ElementId,
    pub key_id: KeyId,
    pub layer: Layer,
    pub shape: CapShape,
    pub face: CapFace,
    pub selected: bool,
    pub multi_selected: bool,
    pub pressure: Option<u8>,
    pub customized: bool,
    pub popover: Option<AnyElement>,
    pub interaction: CapInteraction,
}

impl Cap {
    fn is_disabled(&self) -> bool {
        matches!(self.face, CapFace::Bound { disabled: true, .. })
    }

    fn legend_color(&self) -> Rgba {
        match &self.face {
            CapFace::Bound { disabled: true, .. } => palette::mute(),
            CapFace::Lit(face) if self.shape == CapShape::Grid || !self.selected => face.legend,
            _ if self.shape == CapShape::Grid || self.selected => palette::ink(),
            _ => palette::dim(),
        }
    }

    fn plate(&self) -> Stateful<Div> {
        let highlighted = self.selected || self.multi_selected;
        let plate = column()
            .id(self.element_id.clone())
            .relative()
            .items_center()
            .justify_center()
            .rounded(scaled(CAP_RADIUS))
            .bg(palette::vertical_gradient(
                palette::panel_2(),
                palette::panel_0(),
            ))
            .outlined(if highlighted {
                palette::rust()
            } else {
                palette::line()
            })
            .shadow_sm()
            .when(!highlighted, |plate| {
                plate.hover(|style| style.border_color(palette::mute()))
            })
            .cursor_pointer();

        match self.shape {
            CapShape::Grid => plate.size(scaled(CAP_SIZE)),
            CapShape::Direction {
                left_percent,
                top_percent,
            } => plate
                .absolute()
                .left(scaled(THUMB_PAD_SIZE * left_percent / 100.0))
                .top(scaled(THUMB_PAD_SIZE * top_percent / 100.0))
                .size(scaled(DIRECTION_CAP_SIZE)),
            CapShape::Bar => plate
                .w(scaled(THUMB_PAD_SIZE))
                .h(scaled(DIRECTION_CAP_SIZE)),
            CapShape::Disc => plate.size(scaled(THUMB_BUTTON_SIZE)).rounded_full(),
        }
    }

    /// The small caps have room for one text, so the function replaces the legend.
    fn legend(&self) -> SharedString {
        match (&self.face, self.shape) {
            (CapFace::Bound { function, .. }, CapShape::Direction { .. } | CapShape::Disc)
                if !function.is_empty() =>
            {
                function.clone().into()
            }
            (CapFace::Lit(_) | CapFace::Plain, CapShape::Bar) => "THUMB · SPACE".into(),
            _ => self.key_id.legend().into(),
        }
    }

    fn legend_text(&self) -> Div {
        let legend = div()
            .monospace()
            .text_color(self.legend_color())
            .when(self.is_disabled(), |legend| legend.line_through())
            .child(self.legend());

        match self.shape {
            CapShape::Grid => legend.text_scaled(11.).font_weight(FontWeight::SEMIBOLD),
            CapShape::Direction { .. } => legend.text_scaled(9.5).font_weight(FontWeight::SEMIBOLD),
            CapShape::Bar => legend.text_scaled(9.5),
            CapShape::Disc => legend
                .text_scaled(9.5)
                .max_w(scaled(THUMB_BUTTON_SIZE - 12.0))
                .truncate(),
        }
    }

    fn function_text(&self) -> Option<Div> {
        let max_width = match self.shape {
            CapShape::Grid => CAP_SIZE - 6.0,
            CapShape::Bar => THUMB_PAD_SIZE - 16.0,
            CapShape::Direction { .. } | CapShape::Disc => return None,
        };
        let CapFace::Bound { function, .. } = &self.face else {
            return None;
        };
        if function.is_empty() {
            return None;
        }

        Some(
            div()
                .mt(scaled(3.))
                .max_w(scaled(max_width))
                .truncate()
                .monospace()
                .text_scaled(8.)
                .text_color(if self.selected {
                    palette::rust()
                } else {
                    palette::dim()
                })
                .child(function.clone()),
        )
    }

    fn pressure_fill(&self, pressure: u8) -> Div {
        let height = if self.shape == CapShape::Bar {
            DIRECTION_CAP_SIZE
        } else {
            CAP_SIZE
        };
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(scaled(height * f32::from(pressure) / 255.0))
            .rounded(scaled(CAP_RADIUS))
            .bg(linear_gradient(
                0.,
                linear_color_stop(palette::live(), 0.),
                linear_color_stop(palette::live_deep(), 1.),
            ))
            .opacity(0.3)
    }
}

impl RenderOnce for Cap {
    fn render(self, _window: &mut Window, _app_context: &mut App) -> impl IntoElement {
        let cap_element = self
            .plate()
            .when_some(
                match &self.face {
                    CapFace::Lit(face) => Some(face.background),
                    _ => None,
                },
                |cap_element, background| cap_element.bg(background),
            )
            .when(self.is_disabled(), |cap_element| cap_element.opacity(0.4))
            .when(self.multi_selected, |cap_element| {
                cap_element.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(scaled(CAP_RADIUS))
                        .bg(palette::rust_wash()),
                )
            })
            .when_some(self.pressure, |cap_element, pressure| {
                cap_element.child(self.pressure_fill(pressure))
            })
            .child(self.legend_text())
            .children(self.function_text())
            .when(self.customized, |cap_element| {
                cap_element.child(
                    div()
                        .absolute()
                        .top(scaled(5.))
                        .right(scaled(5.))
                        .size(scaled(5.))
                        .rounded_full()
                        .bg(palette::amber()),
                )
            });

        self.interaction
            .attach(cap_element, self.key_id, self.layer)
            .children(self.popover)
    }
}

impl CapInteraction {
    /// Every variant keeps the press from reaching the page, which would treat it as a
    /// click beside the board.
    pub fn attach(self, target: Stateful<Div>, key_id: KeyId, layer: Layer) -> Stateful<Div> {
        match self {
            CapInteraction::None => target.block_mouse_down(),
            CapInteraction::Select(on_select) => {
                target
                    .block_mouse_down()
                    .on_click(move |_, window, app_context| {
                        on_select(key_id, layer, window, app_context)
                    })
            }
            CapInteraction::Track(on_pointer) => track_pointer(target, key_id, on_pointer),
        }
    }
}

fn track_pointer(
    target: Stateful<Div>,
    key_id: KeyId,
    on_pointer: PointerHandler,
) -> Stateful<Div> {
    let on_press = on_pointer.clone();
    let on_drag = on_pointer.clone();
    let report = move |phase, shift| CapPointer {
        key_id,
        phase,
        shift,
    };

    target
        .on_mouse_down(
            MouseButton::Left,
            move |event: &MouseDownEvent, window, app_context| {
                app_context.stop_propagation();
                on_press(
                    report(CapPhase::Pressed, event.modifiers.shift),
                    window,
                    app_context,
                );
            },
        )
        .on_mouse_up(
            MouseButton::Left,
            move |event: &MouseUpEvent, window, app_context| {
                on_pointer(
                    report(CapPhase::Released, event.modifiers.shift),
                    window,
                    app_context,
                );
            },
        )
        // `on_hover` does not say which buttons are held.
        .on_mouse_move(move |event: &MouseMoveEvent, window, app_context| {
            if event.pressed_button == Some(MouseButton::Left) {
                on_drag(
                    report(CapPhase::Dragged, event.modifiers.shift),
                    window,
                    app_context,
                );
            }
        })
}
