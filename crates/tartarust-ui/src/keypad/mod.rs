mod cap;
mod geometry;
mod lighting_preview;

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, App, Div, ElementId, FontWeight, Rgba, Window, div};

use self::cap::{Cap, CapFace, CapInteraction, CapShape};
use self::geometry::{
    CAP_GAP, CLUSTER_GAP, CLUSTER_ROW_GAP, DIRECTION_CAP_SIZE, HUB_HEIGHT, HUB_WIDTH, INPUT_COUNT,
    THUMB_PAD_LAYOUT, THUMB_PAD_SIZE, WHEEL_HEIGHT, WHEEL_WIDTH, input_index,
};
use self::lighting_preview::LitFace;
use tartarust_ipc::ControlId;

use crate::elements::{InstrumentStyle, column, row};
use crate::model::{
    BindAction, GRID_ROWS, KeyId, Layer, LightingState, ThumbAxisMode, WheelDirection, cap_function,
};
use crate::theme::{palette, scaled};

pub use self::cap::{CapPhase, CapPointer, PointerHandler, SelectHandler};
pub use self::geometry::cap_width;

pub type AxisModeHandler = Rc<dyn Fn(ThumbAxisMode, &mut Window, &mut App)>;

pub enum KeypadMode {
    Binds(BTreeMap<ControlId, BindAction>),
    Lighting(LightingState),
    /// Live pressure. Hides the inputs that do not report any.
    Pressure(Pressures),
}

/// Pressure per input. An array, because the calibration screen rebuilds it on every
/// frame while a fill is moving.
#[derive(Clone, Copy)]
pub struct Pressures([Option<u8>; INPUT_COUNT]);

impl Default for Pressures {
    fn default() -> Self {
        Self([None; INPUT_COUNT])
    }
}

impl Pressures {
    pub fn set(&mut self, key_id: KeyId, pressure: u8) {
        self.0[input_index(key_id)] = Some(pressure);
    }
}

#[derive(IntoElement)]
pub struct Keypad {
    mode: KeypadMode,
    layer: Layer,
    thumb_axis_mode: ThumbAxisMode,
    selected: Option<KeyId>,
    multi_selected: BTreeSet<KeyId>,
    customized: BTreeSet<KeyId>,
    popover: Option<AnyElement>,
    interaction: CapInteraction,
    on_axis_mode: Option<AxisModeHandler>,
}

impl Keypad {
    /// `layer` keeps the element ids of two boards in one window apart, and is passed to
    /// the select handler.
    pub fn new(mode: KeypadMode, layer: Layer) -> Self {
        Self {
            mode,
            layer,
            thumb_axis_mode: ThumbAxisMode::default(),
            selected: None,
            multi_selected: BTreeSet::new(),
            customized: BTreeSet::new(),
            popover: None,
            interaction: CapInteraction::default(),
            on_axis_mode: None,
        }
    }

    pub fn thumb_axis_mode(mut self, mode: ThumbAxisMode) -> Self {
        self.thumb_axis_mode = mode;
        self
    }

    pub fn selected(mut self, key_id: Option<KeyId>) -> Self {
        self.selected = key_id;
        self
    }

    pub fn multi_selected(mut self, keys: BTreeSet<KeyId>) -> Self {
        self.multi_selected = keys;
        self
    }

    pub fn customized(mut self, keys: BTreeSet<KeyId>) -> Self {
        self.customized = keys;
        self
    }

    /// Rendered inside the selected cap, so its position is relative to that cap.
    pub fn popover(mut self, popover: Option<AnyElement>) -> Self {
        self.popover = popover;
        self
    }

    /// Replaces [`Self::on_cap_pointer`].
    pub fn on_select(mut self, handler: SelectHandler) -> Self {
        self.interaction = CapInteraction::Select(handler);
        self
    }

    /// Replaces [`Self::on_select`].
    pub fn on_cap_pointer(mut self, handler: PointerHandler) -> Self {
        self.interaction = CapInteraction::Track(handler);
        self
    }

    pub fn on_axis_mode(mut self, handler: AxisModeHandler) -> Self {
        self.on_axis_mode = Some(handler);
        self
    }

    fn element_id(&self, prefix: &'static str, key_id: KeyId) -> ElementId {
        let layer_offset = match self.layer {
            Layer::Base => 0,
            Layer::Hypershift => INPUT_COUNT,
        };
        (prefix, layer_offset + input_index(key_id)).into()
    }

    fn face(&self, key_id: KeyId) -> CapFace {
        match &self.mode {
            KeypadMode::Binds(binds) => {
                let bind = key_id.control().and_then(|control| binds.get(&control));
                CapFace::Bound {
                    function: cap_function(key_id, bind),
                    disabled: bind == Some(&BindAction::Disable),
                }
            }
            KeypadMode::Lighting(lighting) => CapFace::Lit(LitFace::new(lighting, key_id)),
            KeypadMode::Pressure(_) => CapFace::Plain,
        }
    }

    fn cap(&mut self, key_id: KeyId, shape: CapShape) -> Cap {
        let selected = self.selected == Some(key_id);
        Cap {
            element_id: self.element_id("keypad-cap", key_id),
            key_id,
            layer: self.layer,
            shape,
            face: self.face(key_id),
            selected,
            multi_selected: self.multi_selected.contains(&key_id),
            pressure: match &self.mode {
                KeypadMode::Pressure(pressures) => pressures.0[input_index(key_id)],
                KeypadMode::Binds(_) | KeypadMode::Lighting(_) => None,
            },
            customized: self.customized.contains(&key_id),
            popover: if selected { self.popover.take() } else { None },
            interaction: self.interaction.clone(),
        }
    }

    fn main_block(&mut self) -> Div {
        let mut keys = (0u8..).map(KeyId::Grid);
        let rows = GRID_ROWS.map(|key_count| {
            let caps: Vec<Cap> = keys
                .by_ref()
                .take(key_count)
                .map(|key_id| self.cap(key_id, CapShape::Grid))
                .collect();
            div().flex().gap(scaled(CAP_GAP)).children(caps)
        });
        column().gap(scaled(CAP_GAP)).children(rows)
    }

    fn thumb_pad(&mut self) -> Div {
        let four_way = self.thumb_axis_mode == ThumbAxisMode::Four;
        let caps: Vec<Cap> = THUMB_PAD_LAYOUT
            .into_iter()
            .filter(|(direction, ..)| !(four_way && direction.is_diagonal()))
            .map(|(direction, left_percent, top_percent)| {
                self.cap(
                    KeyId::Thumb(direction),
                    CapShape::Direction {
                        left_percent,
                        top_percent,
                    },
                )
            })
            .collect();

        div()
            .relative()
            .size(scaled(THUMB_PAD_SIZE))
            .children(caps)
            .child(self.hub())
    }

    fn hub(&self) -> AnyElement {
        let (label, other_mode) = match self.thumb_axis_mode {
            ThumbAxisMode::Four => ("4-WAY", ThumbAxisMode::Eight),
            ThumbAxisMode::Eight => ("8-WAY", ThumbAxisMode::Four),
        };
        let hub_base = |width: f32, height: f32| {
            div()
                .absolute()
                .left(scaled((THUMB_PAD_SIZE - width) / 2.0))
                .top(scaled((THUMB_PAD_SIZE - height) / 2.0))
                .w(scaled(width))
                .h(scaled(height))
                .centered()
                .border_1()
                .monospace()
                .child(label)
        };

        if !matches!(self.mode, KeypadMode::Binds(_)) {
            return hub_base(DIRECTION_CAP_SIZE, DIRECTION_CAP_SIZE)
                .rounded_full()
                .bg(palette::panel_1())
                .border_dashed()
                .border_color(palette::line())
                .text_scaled(7.5)
                .text_color(palette::mute())
                .into_any_element();
        }

        let on_axis_mode = self.on_axis_mode.clone();
        let toggle = hub_base(HUB_WIDTH, HUB_HEIGHT)
            .id(("keypad-hub", self.layer as usize))
            .control_corners()
            .text_scaled(7.)
            .font_weight(FontWeight::BOLD)
            .cursor_pointer()
            .block_mouse_down()
            .when_some(on_axis_mode, |toggle, on_axis_mode| {
                toggle.on_click(move |_, window, app_context| {
                    on_axis_mode(other_mode, window, app_context)
                })
            });
        match self.thumb_axis_mode {
            ThumbAxisMode::Four => toggle
                .bg(palette::rust())
                .border_color(palette::rust())
                .text_color(palette::chassis()),
            ThumbAxisMode::Eight => toggle
                .bg(palette::panel_2())
                .border_color(palette::line())
                .text_color(palette::dim())
                .hover(|style| {
                    style
                        .text_color(palette::ink())
                        .border_color(palette::mute())
                }),
        }
        .into_any_element()
    }

    fn wheel(&self) -> Div {
        let lit_face = match &self.mode {
            KeypadMode::Lighting(lighting) => {
                Some(LitFace::new(lighting, KeyId::Wheel(WheelDirection::Up)))
            }
            KeypadMode::Binds(_) | KeypadMode::Pressure(_) => None,
        };
        let segment_color = lit_face.map_or_else(palette::dim, |face| face.legend);

        let wheel = row()
            .justify_around()
            .w(scaled(WHEEL_WIDTH))
            .h(scaled(WHEEL_HEIGHT))
            .rounded_full()
            .bg(palette::vertical_gradient(
                palette::panel_2(),
                palette::panel_0(),
            ))
            .outlined(palette::line())
            .shadow_sm()
            .monospace()
            .text_scaled(10.);
        wheel
            .when_some(lit_face, |wheel, face| wheel.bg(face.background))
            .children(
                [WheelDirection::Up, WheelDirection::Down]
                    .map(|direction| self.wheel_segment(direction, segment_color)),
            )
    }

    fn wheel_segment(&self, direction: WheelDirection, resting_color: Rgba) -> impl IntoElement {
        let key_id = KeyId::Wheel(direction);
        let segment = div()
            .id(self.element_id("keypad-wheel", key_id))
            .padded(6., 4.)
            .control_corners()
            .cursor_pointer()
            .child(key_id.legend());
        let segment = if self.selected == Some(key_id) {
            segment.text_color(palette::rust())
        } else {
            segment
                .text_color(resting_color)
                .hover(|style| style.text_color(palette::ink()))
        };
        self.interaction.clone().attach(segment, key_id, self.layer)
    }
}

impl RenderOnce for Keypad {
    fn render(mut self, _window: &mut Window, _app_context: &mut App) -> impl IntoElement {
        let analog_only = matches!(self.mode, KeypadMode::Pressure(_));
        let main_block = self.main_block();
        let spacebar = self.cap(KeyId::Space, CapShape::Bar);
        let cluster = column().gap(scaled(CLUSTER_ROW_GAP)).items_center();

        let board = div().flex().gap(scaled(CLUSTER_GAP)).child(main_block);
        let board = if analog_only {
            board
                .flex_col()
                .items_center()
                .child(cluster.child(spacebar))
        } else {
            let thumb_button = self.cap(KeyId::ThumbButton, CapShape::Disc);
            board.items_start().justify_center().child(
                cluster
                    .child(self.thumb_pad())
                    .child(self.wheel())
                    .child(spacebar)
                    .child(thumb_button),
            )
        };

        let engraving = div()
            .monospace()
            .text_scaled(8.)
            .text_color(palette::mute())
            .opacity(0.75)
            .child("TARTARUS PRO · USB 1532:0244");
        column().items_center().child(
            column()
                .items_center()
                .pt(scaled(16.))
                .px(scaled(18.))
                .pb(scaled(22.))
                .rounded(scaled(12.))
                .bg(palette::vertical_gradient(
                    palette::panel_1(),
                    palette::panel_0(),
                ))
                .outlined(palette::line())
                .shadow_lg()
                .child(board)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .justify_end()
                        .mt(scaled(10.))
                        .child(engraving),
                ),
        )
    }
}
