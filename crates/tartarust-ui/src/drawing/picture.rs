use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    App, Bounds, Corners, DevicePixels, Div, ElementId, Entity, MouseButton, MouseMoveEvent, Path,
    PathBuilder, Pixels, RenderImage, Rgba, Stateful, TransformationMatrix, Window, canvas, div,
    point, px, rgba, size,
};
use kurbo::{BezPath, PathEl, Point, Rect, Shape};

use super::rendering::{Bodies, Layer};
use super::{Drawing, Lamp, Mask, Overlay, PartId, Ring, part};
use crate::theme::{palette, scaled};

/// How far a flattened curve may be off, in units of the view box.
const CURVE_TOLERANCE: f64 = 0.3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerPhase {
    Pressed,
    /// The pointer has reached the part with the button held.
    Dragged,
    Released,
}

#[derive(Clone, Copy, Debug)]
pub struct PartPointer {
    pub part: PartId,
    pub phase: PointerPhase,
    /// Shift or Control is held.
    pub adds: bool,
}

pub type PointerHandler = Rc<dyn Fn(PartPointer, &mut Window, &mut App)>;

/// How far a key is pressed.
#[derive(Clone, Copy)]
pub struct Level {
    pub part: PartId,
    /// From 0 to 1.
    pub depth: f32,
    pub is_actuated: bool,
}

/// Where the drawing is in the window.
#[derive(Clone, Copy, Default)]
struct Frame {
    /// Of the view box.
    bounds: Bounds<Pixels>,
    image_bounds: Bounds<Pixels>,
    /// Pixels for each unit of the view box.
    scale: f64,
}

#[derive(Default)]
struct PictureState {
    frame: Frame,
    hovered: Option<PartId>,
    pressed: Option<PartId>,
    overlay: Layer,
}

/// Fills its parent and shows the whole drawing in the middle of it.
#[derive(IntoElement)]
pub struct DevicePicture {
    element_id: ElementId,
    drawing: Drawing,
    ring: Option<Ring>,
    lamps: Vec<Lamp>,
    overlay: Overlay,
    selected: Vec<PartId>,
    levels: Vec<Level>,
    reacts: fn(PartId) -> bool,
    on_pointer: Option<PointerHandler>,
}

impl DevicePicture {
    pub fn new(element_id: impl Into<ElementId>, drawing: Drawing) -> Self {
        Self {
            element_id: element_id.into(),
            drawing,
            ring: None,
            lamps: Vec::new(),
            overlay: Overlay::default(),
            selected: Vec::new(),
            levels: Vec::new(),
            reacts: |_| true,
            on_pointer: None,
        }
    }

    pub fn lamps(mut self, lamps: Vec<Lamp>) -> Self {
        self.lamps = lamps;
        self
    }

    pub fn ring(mut self, ring: Ring) -> Self {
        self.ring = Some(ring);
        self
    }

    pub fn overlay(mut self, overlay: Overlay) -> Self {
        self.overlay = overlay;
        self
    }

    pub fn selected(mut self, parts: impl IntoIterator<Item = PartId>) -> Self {
        self.selected = parts.into_iter().collect();
        self
    }

    pub fn levels(mut self, levels: Vec<Level>) -> Self {
        self.levels = levels;
        self
    }

    /// As high as its parent, but not higher than `tallest` in design pixels.
    pub fn upright(self, tallest: f32) -> Div {
        div()
            .h_full()
            .max_h(scaled(tallest))
            .min_w_0()
            .aspect_ratio(self.drawing.aspect_ratio())
            .child(self)
    }

    pub fn on_pointer(mut self, reacts: fn(PartId) -> bool, handler: PointerHandler) -> Self {
        self.reacts = reacts;
        self.on_pointer = Some(handler);
        self
    }
}

impl Frame {
    fn fit(drawing: Drawing, available: Bounds<Pixels>, scale_factor: f32) -> Self {
        let view_box = drawing.sheet().view_box;
        let scale = (f64::from(available.size.width) / view_box.width())
            .min(f64::from(available.size.height) / view_box.height());
        let snapped =
            |length: f64| px((length * f64::from(scale_factor)).round() as f32) / scale_factor;
        let place = |bounds: Rect| {
            let shown = size(
                px((bounds.width() * scale) as f32),
                px((bounds.height() * scale) as f32),
            );
            Bounds::centered_at(available.center(), shown)
        };

        // On whole device pixels, so that the images are not resampled.
        let image = place(drawing.sheet().image_box());
        let image_bounds = Bounds::new(
            image.origin.map(|length| snapped(length.into())),
            image.size.map(|length| snapped(length.into())),
        );
        Frame {
            bounds: place(view_box),
            image_bounds,
            scale,
        }
    }

    fn to_window(self, drawing: Drawing, position: Point) -> gpui::Point<Pixels> {
        let view_box = drawing.sheet().view_box;
        let across = (position.x - view_box.x0) * self.scale;
        let down = (position.y - view_box.y0) * self.scale;
        self.bounds.origin + point(px(across as f32), px(down as f32))
    }

    fn to_drawing(self, drawing: Drawing, position: gpui::Point<Pixels>) -> Point {
        let view_box = drawing.sheet().view_box;
        let inside = position - self.bounds.origin;
        Point::new(
            view_box.x0 + f64::from(inside.x) / self.scale,
            view_box.y0 + f64::from(inside.y) / self.scale,
        )
    }

    fn path(self, drawing: Drawing, outline: &BezPath, mut builder: PathBuilder) -> Option<Path> {
        let place = |position| self.to_window(drawing, position);
        for element in outline {
            match element {
                PathEl::MoveTo(to) => builder.move_to(place(to)),
                PathEl::LineTo(to) => builder.line_to(place(to)),
                PathEl::QuadTo(control, to) => builder.curve_to(place(to), place(control)),
                PathEl::CurveTo(first, second, to) => {
                    builder.cubic_bezier_to(place(to), place(first), place(second));
                }
                PathEl::ClosePath => builder.close(),
            }
        }
        builder.build().ok()
    }

    fn paint_mask(
        self,
        drawing: Drawing,
        mask: &Mask,
        color: Rgba,
        window: &mut Window,
        app_context: &App,
    ) {
        let bounds = Bounds::from_corners(
            self.to_window(drawing, mask.bounds.origin()),
            self.to_window(drawing, Point::new(mask.bounds.x1, mask.bounds.y1)),
        );
        let painted = window.paint_svg(
            bounds,
            mask.name.clone(),
            Some(mask.svg.as_bytes()),
            TransformationMatrix::unit(),
            color.into(),
            app_context,
        );
        if let Err(error) = painted {
            tracing::error!(%error, name = %mask.name, "cannot paint a light");
        }
    }
}

/// The part of the outline that lies below `top`.
fn filled_below(outline: &BezPath, top: f64) -> BezPath {
    let mut corners: Vec<Point> = Vec::new();
    kurbo::flatten(outline, CURVE_TOLERANCE, |element| {
        if let PathEl::MoveTo(to) | PathEl::LineTo(to) = element {
            corners.push(to);
        }
    });

    let mut filled: Vec<Point> = Vec::new();
    for (index, &corner) in corners.iter().enumerate() {
        let next = corners[(index + 1) % corners.len()];
        if corner.y >= top {
            filled.push(corner);
        }
        if (corner.y >= top) != (next.y >= top) {
            filled.push(corner.lerp(next, (top - corner.y) / (next.y - corner.y)));
        }
    }

    let Some((first, rest)) = filled.split_first() else {
        return BezPath::new();
    };
    let lines = rest.iter().map(|corner| PathEl::LineTo(*corner));
    let elements = std::iter::once(PathEl::MoveTo(*first)).chain(lines);
    elements.chain([PathEl::ClosePath]).collect()
}

struct Shapes {
    drawing: Drawing,
    hovered: Option<PartId>,
    selected: Vec<PartId>,
    levels: Vec<Level>,
}

impl Shapes {
    fn paint(&self, frame: Frame, window: &mut Window) {
        let outline_of = |part_id| self.drawing.part(part_id).map(|part| &part.outline);
        let mut fill = |outline: &BezPath, color: Rgba| {
            if let Some(path) = frame.path(self.drawing, outline, PathBuilder::fill()) {
                window.paint_path(path, color);
            }
        };

        for level in &self.levels {
            if let Some(outline) = outline_of(level.part)
                && level.depth > 0.
            {
                let bounds = outline.bounding_box();
                let top = bounds.y1 - bounds.height() * f64::from(level.depth);
                fill(&filled_below(outline, top), palette::live_fill());
            }
        }
        if let Some(outline) = self.hovered.and_then(outline_of) {
            fill(outline, rgba(0xFFFFFF1F));
        }
        for outline in self.selected.iter().copied().filter_map(outline_of) {
            fill(outline, palette::rust_fill());
        }

        let actuated = self.levels.iter().filter(|level| level.is_actuated);
        let actuated = actuated.map(|level| (level.part, palette::live()));
        let selected = self
            .selected
            .iter()
            .map(|part| (*part, palette::rust_line()));
        for (part_id, color) in actuated.chain(selected) {
            let path = outline_of(part_id).and_then(|outline| {
                frame.path(self.drawing, outline, PathBuilder::stroke(scaled(1.5)))
            });
            if let Some(path) = path {
                window.paint_path(path, color);
            }
        }
    }
}

impl RenderOnce for DevicePicture {
    fn render(self, window: &mut Window, app_context: &mut App) -> impl IntoElement {
        let state: Entity<PictureState> =
            window.use_keyed_state(self.element_id.clone(), app_context, |_, _| {
                PictureState::default()
            });
        let drawing = self.drawing;
        let hovered = state
            .read(app_context)
            .hovered
            .filter(|part| drawing.part(*part).is_some() && self.on_pointer.is_some());
        let shapes = Shapes {
            drawing,
            hovered,
            selected: self.selected,
            levels: self.levels,
        };

        let overlay = self.overlay;
        let (ring, lamps) = (self.ring, self.lamps);
        let painted_state = state.clone();
        let picture = canvas(
            move |available, window, app_context| {
                let frame = Frame::fit(drawing, available, window.scale_factor());
                let images = painted_state.update(app_context, |state, context| {
                    state.frame = frame;
                    let pixels = frame.image_bounds.size.map(|length| {
                        DevicePixels((f32::from(length) * window.scale_factor()).round() as i32)
                    });
                    if pixels.width.0 <= 0 || pixels.height.0 <= 0 {
                        return Images::default();
                    }

                    let sheet = drawing.sheet();
                    let labels = (!overlay.is_empty()).then(|| overlay.to_svg(sheet.image_box()));
                    Images {
                        below: sheet
                            .below
                            .and_then(|svg| Bodies::get(svg, pixels, context)),
                        body: Bodies::get(sheet.body, pixels, context),
                        overlay: labels.and_then(|svg| state.overlay.get(svg, pixels, context)),
                    }
                });
                (frame, images)
            },
            move |_, (frame, images), window, app_context| {
                let paint = |image: Option<Arc<RenderImage>>, window: &mut Window| {
                    if let Some(image) = image {
                        let bounds = frame.image_bounds;
                        let corners = Corners::default();
                        let _ = window.paint_image(bounds, bounds, corners, image, 0, false);
                    }
                };
                let paint_lamps = |is_below: bool, window: &mut Window| {
                    for lamp in lamps.iter().filter(|lamp| lamp.is_below == is_below) {
                        frame.paint_mask(drawing, lamp.mask, lamp.color, window, app_context);
                    }
                };
                // One layer each, because GPUI draws the kinds of shapes in a fixed order within one.
                window.paint_layer(|window| paint(images.below, window));
                if let Some(ring) = ring {
                    window.paint_layer(|window| {
                        for (wedge, color) in ring.wedges() {
                            if let Some(path) = frame.path(drawing, &wedge, PathBuilder::fill()) {
                                window.paint_path(path, color);
                            }
                        }
                    });
                    window.paint_layer(|window| {
                        let bench = palette::panel_0();
                        frame.paint_mask(drawing, ring.cover, bench, window, app_context);
                    });
                }
                window.paint_layer(|window| paint_lamps(true, window));
                window.paint_layer(|window| paint(images.body, window));
                window.paint_layer(|window| shapes.paint(frame, window));
                window.paint_layer(|window| paint_lamps(false, window));
                window.paint_layer(|window| paint(images.overlay, window));
            },
        );

        let element = div()
            .id(self.element_id)
            .relative()
            .size_full()
            .child(picture.absolute().size_full());
        match self.on_pointer {
            Some(handler) => with_pointer(element, state, drawing, self.reacts, handler)
                .when(hovered.is_some(), |element| element.cursor_pointer()),
            None => element,
        }
    }
}

#[derive(Default)]
struct Images {
    below: Option<Arc<RenderImage>>,
    body: Option<Arc<RenderImage>>,
    overlay: Option<Arc<RenderImage>>,
}

fn with_pointer(
    element: Stateful<Div>,
    state: Entity<PictureState>,
    drawing: Drawing,
    reacts: fn(PartId) -> bool,
    handler: PointerHandler,
) -> Stateful<Div> {
    let part_at = move |state: &PictureState, position| {
        let position = state.frame.to_drawing(drawing, position);
        part::at(&drawing.sheet().parts, position).filter(|part| reacts(*part))
    };
    let (moved, pressed, released, left) = (state.clone(), state.clone(), state.clone(), state);
    let (on_move, on_press, on_release) = (handler.clone(), handler.clone(), handler);

    element
        .on_mouse_move(move |event: &MouseMoveEvent, window, app_context| {
            let is_held = event.pressed_button == Some(MouseButton::Left);
            let reached = moved.update(app_context, |state, context| {
                let part = part_at(state, event.position);
                if state.hovered == part {
                    return None;
                }
                state.hovered = part;
                context.notify();
                part.filter(|_| is_held && state.pressed.is_some())
            });
            if let Some(part) = reached {
                let phase = PointerPhase::Dragged;
                let pointer = PartPointer {
                    part,
                    phase,
                    adds: false,
                };
                on_move(pointer, window, app_context);
            }
        })
        .on_mouse_down(MouseButton::Left, move |event, window, app_context| {
            let part = pressed.update(app_context, |state, _| {
                state.pressed = part_at(state, event.position);
                state.pressed
            });
            if let Some(part) = part {
                let pointer = PartPointer {
                    part,
                    phase: PointerPhase::Pressed,
                    adds: event.modifiers.shift || event.modifiers.control,
                };
                on_press(pointer, window, app_context);
            }
        })
        .capture_any_mouse_up(move |_, window, app_context| {
            let part = released.update(app_context, |state, _| state.pressed.take());
            if let Some(part) = part {
                let pointer = PartPointer {
                    part,
                    phase: PointerPhase::Released,
                    adds: false,
                };
                on_release(pointer, window, app_context);
            }
        })
        .on_hover(move |is_hovered, _, app_context| {
            if !is_hovered {
                left.update(app_context, |state, context| {
                    state.hovered = None;
                    context.notify();
                });
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pressed_key_fills_from_below() {
        let outline = Rect::new(0., 0., 10., 20.).to_path(CURVE_TOLERANCE);
        let filled = |depth| filled_below(&outline, 20. - 20. * depth).area().abs();
        assert_eq!(filled(0.25), 50.);
        assert_eq!(filled(1.), 200.);
        assert_eq!(filled(0.), 0.);

        // A tilted key keeps its slope at the sides.
        let tilted = BezPath::from_svg("M10 0L20 10L10 20L0 10Z").unwrap();
        assert_eq!(filled_below(&tilted, 10.).area().abs(), 100.);
    }
}
