//! The Tartarus from above, and its thumb pad next to it.

use gpui::prelude::*;
use gpui::{Context, Div, relative, rgb};
use kurbo::{Point, Vec2};
use tartarust_ipc::{ControlId, Edit, RemappedDevice, ThumbDirection};

use super::Customize;
use crate::drawing::{DevicePicture, Drawing, INK, Overlay, PartId, PointerHandler, hex};
use crate::elements::stage;
use crate::model::{AppState, Layer, ThumbAxisMode, control_name};
use crate::store;
use crate::theme::{palette, scaled};

const SELECTED_NUMBER: u32 = 0xF0A274;
const TALLEST: f32 = 740.0;
/// Of the thumb pad, compared with the whole keypad.
const THUMB_HEIGHT: f32 = 0.8;
/// The middle of the thumb pad on its drawing.
const PAD_CENTER: Point = Point::new(285., 420.);

pub fn board(state: &AppState, on_pointer: PointerHandler) -> Div {
    let mode = state.profile().thumb_axis_mode;
    let selected = state.view(RemappedDevice::Tartarus).selected;
    let picture = |element_id: &'static str, drawing: Drawing, overlay: Overlay| {
        DevicePicture::new(element_id, drawing)
            .overlay(overlay)
            .selected(selected)
            .on_pointer(|_| true, on_pointer.clone())
    };
    let top = picture("tartarus-top", Drawing::TartarusTop, top_overlay(state));
    let thumb = picture(
        "tartarus-thumb",
        Drawing::TartarusThumb(mode),
        thumb_overlay(state, mode),
    );
    stage()
        .pt(scaled(50.))
        .px(scaled(14.))
        .pb(scaled(14.))
        .child(top.upright(TALLEST))
        .child(
            thumb
                .upright(TALLEST * THUMB_HEIGHT)
                .h(relative(THUMB_HEIGHT)),
        )
}

fn top_overlay(state: &AppState) -> Overlay {
    let selected = state.view(RemappedDevice::Tartarus).selected;
    let mut overlay = Overlay::default();
    for part in &Drawing::TartarusTop.sheet().parts {
        let PartId::Control(control @ ControlId::Grid(key)) = part.id else {
            continue;
        };
        let is_space = key.index() == 19;
        let color = match selected == Some(part.id) {
            true => rgb(SELECTED_NUMBER),
            false => rgb(INK),
        };
        let number = control_name(control);
        overlay.text(
            part,
            Vec2::new(0., -30.),
            part.number_size,
            600,
            color,
            &number,
        );

        let legend = state.legend(control, state.edit_layer);
        let columns = if is_space { 13 } else { 8 };
        overlay.legend(part, Vec2::new(0., 9.), 29., columns, &legend);
    }
    overlay
}

fn thumb_overlay(state: &AppState, mode: ThumbAxisMode) -> Overlay {
    let is_four_way = mode == ThumbAxisMode::Four;
    let (label, fill, ink) = match mode {
        ThumbAxisMode::Four => ("4-WAY", palette::rust(), palette::chassis()),
        ThumbAxisMode::Eight => ("8-WAY", palette::panel_2(), palette::dim()),
    };

    let mut overlay = Overlay::default();
    for part in &Drawing::TartarusThumb(mode).sheet().parts {
        let control = match part.id {
            PartId::Control(control) => control,
            PartId::AxisMode => {
                overlay.draw(&format!(
                    r##"<circle cx="{}" cy="{}" r="36" fill="{}" stroke="#0a0b0c" stroke-width="2"/>"##,
                    PAD_CENTER.x,
                    PAD_CENTER.y,
                    hex(fill),
                ));
                overlay.text(part, Vec2::ZERO, 15., 600, ink, label);
                continue;
            }
            PartId::Wheel => continue,
        };

        let legend = state.legend(control, state.edit_layer);
        match control {
            ControlId::Thumb(direction) => {
                let angle = degrees(direction).to_radians();
                let outwards = Vec2::new(angle.sin(), -angle.cos());
                let is_bound = state.bind_of(control, state.edit_layer).is_some()
                    || state.bind_of(control, Layer::Base).is_some();
                let (radius, size) = match (is_bound, is_four_way) {
                    (false, _) => (92., 28.),
                    (true, true) => (74., 23.),
                    (true, false) => (86., 17.),
                };
                let place = PAD_CENTER + outwards * radius - part.center;
                overlay.legend(part, place, size, 7, &legend);
                if is_bound {
                    let tick = PAD_CENTER + outwards * 119.;
                    overlay.draw(&format!(
                        r#"<path d="M-6 3L0 -4L6 3" transform="translate({} {}) rotate({})" fill="none" stroke="{}" stroke-width="2.5"/>"#,
                        tick.x,
                        tick.y,
                        degrees(direction),
                        hex(palette::mute()),
                    ));
                }
            }
            ControlId::ThumbButton => overlay.legend(part, Vec2::new(0., 2.), 27., 8, &legend),
            ControlId::Grid(_) => {
                let at = |x: f64| Point::new(x, 720.) - part.center;
                let number = control_name(control);
                overlay.text(part, at(160.), 18., 600, rgb(INK), &number);
                overlay.legend(part, at(315.), 27., 16, &legend);
            }
            ControlId::Naga(_) => {}
        }
    }
    overlay
}

/// Clockwise from the top.
fn degrees(direction: ThumbDirection) -> f64 {
    match direction {
        ThumbDirection::Up => 0.,
        ThumbDirection::UpRight => 45.,
        ThumbDirection::Right => 90.,
        ThumbDirection::DownRight => 135.,
        ThumbDirection::Down => 180.,
        ThumbDirection::DownLeft => 225.,
        ThumbDirection::Left => 270.,
        ThumbDirection::UpLeft => 315.,
    }
}

impl Customize {
    pub(super) fn toggle_axis_mode(&mut self, context: &mut Context<Self>) {
        let device = RemappedDevice::Tartarus;
        let (profile, mode) = self.store.update(context, |state, context| {
            let mode = match state.profile().thumb_axis_mode {
                ThumbAxisMode::Four => ThumbAxisMode::Eight,
                ThumbAxisMode::Eight => ThumbAxisMode::Four,
            };
            // Four-way mode hides the diagonals, a selected one included.
            let view = state.view_mut(device);
            let drawing = Drawing::TartarusThumb(mode);
            let is_diagonal = |part: &PartId| {
                matches!(part, PartId::Control(ControlId::Thumb(_)))
                    && drawing.part(*part).is_none()
            };
            view.selected = view.selected.filter(|part| !is_diagonal(part));
            context.notify();
            (view.opened_profile.clone(), mode)
        });
        store::edit(
            &self.store,
            Edit::SetThumbAxisMode { profile, mode },
            context,
        );
    }
}
