use gpui::{App, rgba};
use gpui_component::theme::{Theme, ThemeMode};

use super::{palette, scaled};

/// The components measure in this, and write text at 0.875 of it.
const FONT_SIZE: f32 = 14.0;

pub fn follow_scale(app_context: &mut App) {
    Theme::update(app_context, |theme| theme.font_size = scaled(FONT_SIZE));
}

pub fn apply(app_context: &mut App) {
    // `Theme::change` re-applies the built-in colours, so it has to come first.
    Theme::change(ThemeMode::Dark, None, app_context);
    Theme::update(app_context, |theme| {
        theme.background = palette::chassis().into();
        theme.foreground = palette::ink().into();
        theme.border = palette::line().into();
        theme.input = palette::line().into();
        theme.ring = palette::rust().into();
        theme.selection = palette::rust_wash().into();

        theme.primary = palette::rust().into();
        theme.primary_hover = palette::rust_bright().into();
        theme.primary_active = palette::rust_deep().into();
        theme.primary_foreground = palette::chassis().into();

        theme.secondary = palette::panel_1().into();
        theme.secondary_hover = palette::panel_2().into();
        theme.secondary_active = palette::panel_2().into();
        theme.secondary_foreground = palette::ink().into();

        theme.danger = palette::red().into();
        theme.danger_hover = palette::red().into();
        theme.danger_active = palette::red().into();
        theme.danger_foreground = palette::ink().into();

        theme.muted = palette::panel_1().into();
        theme.muted_foreground = palette::dim().into();
        theme.accent = palette::panel_2().into();
        theme.accent_foreground = palette::ink().into();

        theme.popover = palette::panel_1().into();
        theme.popover_foreground = palette::ink().into();
        theme.overlay = rgba(0x0000_0066).into();

        theme.colors.list = palette::panel_0().into();
        theme.list_hover = palette::panel_1().into();
        theme.list_active = palette::panel_2().into();
        theme.list_active_border = palette::rust().into();

        theme.slider_bar = palette::rust().into();
        theme.slider_thumb = palette::ink().into();
        theme.switch = palette::panel_2().into();
        theme.switch_thumb = palette::ink().into();

        theme.scrollbar = palette::chassis().into();
        theme.scrollbar_thumb = palette::panel_2().into();
        theme.scrollbar_thumb_hover = palette::line().into();

        theme.title_bar = palette::masthead().into();
        theme.title_bar_border = palette::line_soft().into();
        theme.window_border = palette::line_soft().into();

        theme.tab_bar = palette::chassis().into();
        theme.tab = palette::chassis().into();
        theme.tab_foreground = palette::dim().into();
        theme.tab_active = palette::chassis().into();
        theme.tab_active_foreground = palette::ink().into();
    });
}
