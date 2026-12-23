mod component_theme;
mod fonts;
pub mod palette;
mod scale;

use gpui::App;

pub use fonts::{mono_font, sans_font};
pub use scale::{SCALE_STEP, scale, scaled, set_scale};

pub const PANEL_RADIUS: f32 = 6.0;
pub const CONTROL_RADIUS: f32 = 4.0;

/// Call after `gpui_component::init`, which installs its own theme.
pub fn init(app_context: &mut App) {
    fonts::resolve(app_context);
    component_theme::apply(app_context);
    component_theme::follow_scale(app_context);
}
