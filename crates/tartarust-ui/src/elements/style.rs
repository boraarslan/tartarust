use gpui::{InteractiveElement, MouseButton, Styled};

use crate::theme::{CONTROL_RADIUS, PANEL_RADIUS, mono_font, palette, scaled};

/// Sizes are in design pixels.
pub trait InstrumentStyle: Styled {
    fn monospace(self) -> Self {
        self.font_family(mono_font())
    }

    fn text_scaled(self, design_pixels: f32) -> Self {
        self.text_size(scaled(design_pixels))
    }

    fn padded(self, horizontal: f32, vertical: f32) -> Self {
        self.px(scaled(horizontal)).py(scaled(vertical))
    }

    fn centered(self) -> Self {
        self.flex().items_center().justify_center()
    }

    fn outlined(self, color: gpui::Rgba) -> Self {
        self.border_1().border_color(color)
    }

    fn control_corners(self) -> Self {
        self.rounded(scaled(CONTROL_RADIUS))
    }

    fn panel_corners(self) -> Self {
        self.rounded(scaled(PANEL_RADIUS))
    }

    fn raised_panel(self) -> Self {
        self.panel_corners()
            .bg(palette::panel_1())
            .outlined(palette::line())
            .shadow_lg()
    }

    fn block_mouse_down(self) -> Self
    where
        Self: InteractiveElement,
    {
        self.on_mouse_down(MouseButton::Left, |_, _, app_context| {
            app_context.stop_propagation()
        })
    }
}

impl<Target: Styled> InstrumentStyle for Target {}
