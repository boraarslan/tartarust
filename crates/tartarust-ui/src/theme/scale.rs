use std::sync::atomic::{AtomicU32, Ordering};

use gpui::{App, Pixels, px};

use super::component_theme;

const DEFAULT_SCALE: f32 = 1.5;
const MIN_SCALE: f32 = 1.0;
const MAX_SCALE: f32 = 2.25;
pub const SCALE_STEP: f32 = 0.25;

/// Holds the bits of an `f32`, so that [`scaled`] works without an `App` at hand.
static SCALE_BITS: AtomicU32 = AtomicU32::new(DEFAULT_SCALE.to_bits());

pub fn scale() -> f32 {
    f32::from_bits(SCALE_BITS.load(Ordering::Relaxed))
}

pub fn set_scale(requested: f32, app_context: &mut App) {
    let clamped = requested.clamp(MIN_SCALE, MAX_SCALE);
    SCALE_BITS.store(clamped.to_bits(), Ordering::Relaxed);
    component_theme::follow_scale(app_context);
    app_context.refresh_windows();
}

/// Rounded because GPUI keys its glyph atlas on the exact font size and never evicts
/// a tile, so every fractional size would keep another copy of the glyph set.
pub fn scaled(design_pixels: f32) -> Pixels {
    px((design_pixels * scale()).round())
}
