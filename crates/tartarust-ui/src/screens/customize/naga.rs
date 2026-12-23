//! The Naga from above or below with its bindings around it, and its side plate next to it.

use gpui::prelude::*;
use gpui::{
    Context, Div, FontWeight, PathBuilder, Pixels, Point, Rgba, Stateful, Window, canvas, div,
    linear_color_stop, linear_gradient, point, px, rgb,
};
use tartarust_ipc::{ControlId, NagaControl, RemappedDevice, SidePlate};

use super::Customize;
use crate::drawing::{DevicePicture, Drawing, PartId, Plate, PointerHandler};
use crate::elements::{InstrumentStyle, ViewCallback, column, row, status_led};
use crate::model::{AppState, LegendTone, control_name};
use crate::theme::{palette, scaled};

const FIGURE_WIDTH: f32 = 564.0;
const FIGURE_HEIGHT: f32 = 450.0;
const MOUSE_LEFT: f32 = 138.0;
const MOUSE_WIDTH: f32 = 288.0;
const CELL_WIDTH: f32 = 130.0;
const CELL_HEIGHT: f32 = 25.0;
/// From the top of a cell to the middle of its value, where the wire ends.
const CELL_WIRE: f32 = 31.0;
const THUMBNAIL_HEIGHT: f32 = 82.0;
const SIDE_WIDTH: f32 = 620.0;
const SIDE_MOUSE_WIDTH: f32 = 465.0;
const PLATE_ROW_GAP: f32 = 8.0;
/// Three rows, as the plate with the most keys has.
const PLATE_CELLS_HEIGHT: f32 = 3.0 * CELL_HEIGHT + 2.0 * PLATE_ROW_GAP;

const PLATES: [Plate; 3] = [Plate::Twelve, Plate::Six, Plate::Two];

/// The value of a control beside the mouse, and the wire from it. In design pixels of the figure.
struct Callout {
    control: NagaControl,
    left: f32,
    top: f32,
    /// Where the wire ends on the mouse.
    end: (f32, f32),
}

const fn callout(control: NagaControl, left: f32, top: f32, end: (f32, f32)) -> Callout {
    Callout {
        control,
        left,
        top,
        end,
    }
}

const ABOVE: [Callout; 7] = [
    callout(NagaControl::DpiUp, 0., 15., (157.5, 54.)),
    callout(NagaControl::DpiDown, 0., 64., (155., 98.)),
    callout(NagaControl::TiltLeft, 0., 114., (238.5, 103.5)),
    callout(NagaControl::TiltRight, 434., 15., (299., 103.5)),
    callout(NagaControl::RingFinger, 434., 64., (412., 132.)),
    callout(NagaControl::ScrollMode, 434., 127., (280., 178.5)),
    callout(NagaControl::AiPrompt, 434., 184., (280.5, 212.)),
];
const BELOW: [Callout; 1] = [callout(
    NagaControl::ProfileButton,
    434.,
    197.,
    (355.5, 227.),
)];

impl Callout {
    /// Straight out of the cell, then to the control.
    fn wire(&self) -> [(f32, f32); 3] {
        let (end_x, end_y) = self.end;
        let y = self.top + CELL_WIRE;
        let is_left = self.left == 0.;
        let start = if is_left { CELL_WIDTH } else { self.left };
        let bend = match is_left {
            true if end_x > 200. => 195.,
            true => (end_x - 10.).min(150.),
            false => (end_x + (y - end_y).abs() * 0.7)
                .max(end_x + 12.)
                .min(FIGURE_WIDTH - CELL_WIDTH - 4.),
        };
        [(start, y), (bend, y), (end_x, end_y)]
    }
}

pub fn fitted_plate(state: &AppState) -> Option<Plate> {
    match state.naga.mouse.as_ref()?.side_plate? {
        SidePlate::Twelve => Some(Plate::Twelve),
        SidePlate::Six => Some(Plate::Six),
        SidePlate::Two => Some(Plate::Two),
        SidePlate::None => None,
    }
}

/// The plate that has the control, if only one has it.
pub fn plate_of(control: ControlId) -> Option<Plate> {
    match control {
        ControlId::Naga(NagaControl::TwelvePlate(_)) => Some(Plate::Twelve),
        ControlId::Naga(NagaControl::SixPlate(_)) => Some(Plate::Six),
        _ => None,
    }
}

impl Customize {
    pub(super) fn naga_board(
        &self,
        state: &AppState,
        on_pointer: PointerHandler,
        context: &Context<Self>,
    ) -> Div {
        let plate = self.shown_plate(state);
        let views = [false, true].map(|is_flipped| {
            let drawing = match is_flipped {
                false => Drawing::NagaTop(plate),
                true => Drawing::NagaBottom(plate),
            };
            let element_id = if is_flipped {
                "naga-below"
            } else {
                "naga-above"
            };
            thumbnail(element_id, drawing, self.is_flipped == is_flipped)
                .w(scaled(68.))
                .on_click(context.callback(move |customize: &mut Self, _, context| {
                    customize.is_flipped = is_flipped;
                    context.notify();
                }))
        });
        let fitted = fitted_plate(state);
        let plates = PLATES.map(|other| {
            let element_id = match other {
                Plate::Twelve => "naga-plate-12",
                Plate::Six => "naga-plate-6",
                Plate::Two => "naga-plate-2",
            };
            thumbnail(element_id, Drawing::NagaSide(other), plate == other)
                .flex_1()
                .max_w(scaled(150.))
                .on_click(context.callback(move |customize: &mut Self, _, context| {
                    customize.show_plate(other, context);
                }))
                .when(fitted == Some(other), |thumbnail| {
                    let lamp = status_led(Some(palette::live()));
                    thumbnail.child(lamp.absolute().top(scaled(8.)).right(scaled(8.)))
                })
        });

        let mouse = column()
            .flex_none()
            .w(scaled(FIGURE_WIDTH))
            .gap(scaled(16.))
            .child(self.figure(state, plate, on_pointer.clone(), context))
            .child(row().justify_center().gap(scaled(10.)).children(views));
        let side = column()
            .flex_1()
            .min_w(scaled(420.))
            .max_w(scaled(SIDE_WIDTH))
            .h(scaled(FIGURE_HEIGHT + 16. + THUMBNAIL_HEIGHT))
            .gap(scaled(20.))
            .child(
                column()
                    .flex_1()
                    .justify_center()
                    .gap(scaled(24.))
                    .child(side_picture(state, plate, on_pointer))
                    // The same for every plate, so that the mouse stays where it is.
                    .child(
                        self.plate_cells(state, plate, context)
                            .h(scaled(PLATE_CELLS_HEIGHT)),
                    ),
            )
            .child(row().justify_center().gap(scaled(10.)).children(plates));

        div()
            .flex_none()
            .min_w_full()
            .min_h_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(scaled(30.))
            .pt(scaled(50.))
            .px(scaled(14.))
            .pb(scaled(14.))
            .child(mouse)
            .child(side)
    }

    /// The fitted one, until the user looks at another.
    fn shown_plate(&self, state: &AppState) -> Plate {
        let fitted = || fitted_plate(state);
        self.plate.or_else(fitted).unwrap_or(Plate::Twelve)
    }

    fn show_plate(&mut self, plate: Plate, context: &mut Context<Self>) {
        self.plate = Some(plate);
        self.store.update(context, |state, context| {
            let view = state.view_mut(RemappedDevice::Naga);
            // The panel would show a key that cannot be seen any more.
            view.selected = view.selected.filter(|part| match part {
                PartId::Control(control) => plate_of(*control).is_none_or(|own| own == plate),
                PartId::Wheel | PartId::AxisMode => false,
            });
            context.notify();
        });
        context.notify();
    }

    fn figure(
        &self,
        state: &AppState,
        plate: Plate,
        on_pointer: PointerHandler,
        context: &Context<Self>,
    ) -> Div {
        let (drawing, callouts) = match self.is_flipped {
            false => (Drawing::NagaTop(plate), &ABOVE[..]),
            true => (Drawing::NagaBottom(plate), &BELOW[..]),
        };
        let selected = state.view(RemappedDevice::Naga).selected;
        let is_selected =
            |callout: &Callout| selected == Some(PartId::Control(ControlId::Naga(callout.control)));
        let wires: Vec<_> = callouts
            .iter()
            .map(|callout| (callout.wire(), is_selected(callout)))
            .collect();

        div()
            .relative()
            .w(scaled(FIGURE_WIDTH))
            .h(scaled(FIGURE_HEIGHT))
            .child(
                div()
                    .absolute()
                    .left(scaled(MOUSE_LEFT))
                    .w(scaled(MOUSE_WIDTH))
                    .h_full()
                    .child(
                        DevicePicture::new("naga-figure", drawing)
                            .overlay(drawing.printed_numbers(palette::ink()))
                            .selected(selected)
                            .on_pointer(|_| true, on_pointer),
                    ),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        for (wire, is_selected) in wires {
                            paint_wire(bounds.origin, wire, is_selected, window);
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(callouts.iter().map(|callout| {
                let control = ControlId::Naga(callout.control);
                let color = if is_selected(callout) {
                    palette::ink()
                } else {
                    palette::dim()
                };
                column()
                    .absolute()
                    .left(scaled(callout.left))
                    .top(scaled(callout.top))
                    .w(scaled(CELL_WIDTH))
                    .gap(scaled(3.))
                    .child(
                        div()
                            .h(scaled(15.))
                            .monospace()
                            .text_scaled(10.5)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(control_name(control).to_uppercase()),
                    )
                    .child(self.value_cell(state, control, context))
            }))
    }

    /// What the control does now. A click opens it in the panel.
    fn value_cell(
        &self,
        state: &AppState,
        control: ControlId,
        context: &Context<Self>,
    ) -> Stateful<Div> {
        let part = PartId::Control(control);
        let is_selected = state.view(RemappedDevice::Naga).selected == Some(part);
        let legend = state.legend(control, state.edit_layer);
        let cell = div()
            .id(gpui::SharedString::from(control.to_string()))
            .w_full()
            .min_w_0()
            .h(scaled(CELL_HEIGHT))
            .flex()
            .items_center()
            .px(scaled(9.))
            .control_corners()
            .monospace()
            .text_scaled(11.)
            .font_weight(FontWeight::MEDIUM)
            .cursor_pointer()
            .on_click(context.callback(move |customize: &mut Self, _, context| {
                customize.choose(part, context);
            }));

        let (background, line, ink) = match legend.tone {
            LegendTone::Set => (Some(raised()), palette::line(), palette::ink()),
            LegendTone::Hypershift => (Some(raised()), palette::line(), palette::amber()),
            LegendTone::Off => (Some(raised()), palette::line(), palette::mute()),
            LegendTone::Default => {
                let line = match legend.text.is_empty() {
                    true => palette::line_soft(),
                    false => palette::line(),
                };
                (None, line, palette::mute())
            }
        };
        let cell = cell
            .text_color(ink)
            .outlined(if is_selected { palette::rust() } else { line })
            .child(div().truncate().child(legend.text));
        match (is_selected, background) {
            (true, _) => cell.bg(linear_gradient(
                180.,
                linear_color_stop(rgb(0x3A2A1E), 0.),
                linear_color_stop(rgb(0x241A13), 1.),
            )),
            (false, Some(background)) => cell
                .bg(background)
                .hover(|style| style.border_color(palette::mute())),
            (false, None) => cell.hover(|style| style.border_color(palette::mute())),
        }
    }

    fn plate_cells(&self, state: &AppState, plate: Plate, context: &Context<Self>) -> Div {
        // As the keys lie next to each other, row by row.
        let order: &[u8] = match plate {
            Plate::Twelve => &[3, 6, 9, 12, 2, 5, 8, 11, 1, 4, 7, 10],
            Plate::Six => &[1, 2, 3, 6, 5, 4],
            Plate::Two => &[],
        };
        if order.is_empty() {
            let fixed = |name: &'static str| {
                div()
                    .flex_1()
                    .centered()
                    .h(scaled(CELL_HEIGHT))
                    .control_corners()
                    .outlined(palette::line())
                    .border_dashed()
                    .monospace()
                    .text_scaled(11.)
                    .text_color(palette::mute())
                    .child(name)
            };
            return row()
                .items_start()
                .gap(scaled(14.))
                .child(fixed("Forward"))
                .child(fixed("Back"));
        }

        let controls: Vec<ControlId> = ControlId::all_of(RemappedDevice::Naga)
            .filter(|control| plate_of(*control) == Some(plate))
            .collect();
        let columns = if plate == Plate::Twelve { 4 } else { 3 };
        let selected = state.view(RemappedDevice::Naga).selected;
        let rows = order.chunks(columns).map(|numbers| {
            row()
                .gap(scaled(14.))
                .children(numbers.iter().map(|number| {
                    let control = controls[usize::from(*number) - 1];
                    let color = match selected == Some(PartId::Control(control)) {
                        true => palette::ink(),
                        false => palette::dim(),
                    };
                    row()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .flex_none()
                                .w(scaled(27.))
                                .monospace()
                                .text_scaled(13.5)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color)
                                .child(number.to_string()),
                        )
                        .child(self.value_cell(state, control, context))
                }))
        });
        column().gap(scaled(PLATE_ROW_GAP)).children(rows)
    }
}

fn side_picture(state: &AppState, plate: Plate, on_pointer: PointerHandler) -> Div {
    let drawing = Drawing::NagaSide(plate);
    div()
        .w_full()
        .max_w(scaled(SIDE_MOUSE_WIDTH))
        .self_center()
        .aspect_ratio(drawing.aspect_ratio())
        .child(
            DevicePicture::new("naga-side", drawing)
                .overlay(drawing.printed_numbers(palette::ink()))
                .selected(state.view(RemappedDevice::Naga).selected)
                .on_pointer(|_| true, on_pointer),
        )
}

fn thumbnail(element_id: &'static str, drawing: Drawing, is_open: bool) -> Stateful<Div> {
    let picture = DevicePicture::new((element_id, 0usize), drawing)
        .overlay(drawing.printed_numbers(palette::ink()));
    let thumbnail = div()
        .id(element_id)
        .relative()
        .h(scaled(THUMBNAIL_HEIGHT))
        .p(scaled(8.))
        .panel_corners()
        .bg(palette::chassis())
        .cursor_pointer()
        .child(picture);
    if is_open {
        thumbnail.outlined(palette::rust())
    } else {
        thumbnail
            .outlined(palette::line_soft())
            .opacity(0.6)
            .hover(|style| style.opacity(1.).border_color(palette::line()))
    }
}

fn raised() -> gpui::Background {
    palette::vertical_gradient(palette::panel_2(), palette::panel_0())
}

fn paint_wire(
    origin: Point<Pixels>,
    wire: [(f32, f32); 3],
    is_selected: bool,
    window: &mut Window,
) {
    let color: Rgba = match is_selected {
        true => palette::rust(),
        false => palette::mute(),
    };
    let [start, bend, end] = wire.map(|(x, y)| origin + point(scaled(x), scaled(y)));

    let mut line = PathBuilder::stroke(px(if is_selected { 2.4 } else { 1.5 }));
    line.move_to(start);
    line.line_to(bend);
    line.line_to(end);
    if let Ok(line) = line.build() {
        window.paint_path(line, color);
    }

    for (radius, color) in [(4.4, palette::panel_0()), (3.2, color)] {
        let radius = scaled(radius);
        let mut dot = PathBuilder::fill();
        dot.move_to(end - point(radius, px(0.)));
        for side in [1., -1.] {
            let to = end + point(radius * side, px(0.));
            dot.arc_to(point(radius, radius), px(0.), false, true, to);
        }
        if let Ok(dot) = dot.build() {
            window.paint_path(dot, color);
        }
    }
}
