//! Tokens from `docs/design/v5-bench-instrument.md`. Each signal colour has one
//! meaning: rust is the user's selection, live is the device talking, amber is drift
//! from the saved or default state, red is destructive.

use gpui::{Background, Rgba, linear_color_stop, linear_gradient, rgb, rgba};
use tartarust_ipc::Rgb;

macro_rules! tokens {
    ($($token:ident = $color:expr;)*) => {
        $(pub fn $token() -> Rgba { $color })*
    };
}

tokens! {
    chassis = rgb(0x131110);
    masthead = rgb(0x0E0D0C);
    panel_0 = rgb(0x1A1815);
    panel_1 = rgb(0x211E1A);
    panel_2 = rgb(0x2A2620);
    line = rgb(0x39332B);
    line_soft = rgb(0x2A2621);
    scrim = rgba(0x0A09079E);

    ink = rgb(0xECE8DF);
    dim = rgb(0xA39C8D);
    mute = rgb(0x7D7667);

    rust = rgb(0xD96A2B);
    rust_bright = rgb(0xE87F3E);
    rust_deep = rgb(0x8A3F17);
    rust_wash = rgba(0xD96A2B1A);
    rust_fill = rgba(0xD96A2B59);
    rust_line = rgb(0xFF8A47);

    live = rgb(0x7FBF3F);
    live_deep = rgb(0x4C7A26);
    live_wash = rgba(0x7FBF3F1F);
    live_fill = rgba(0x7FBF3F6B);

    amber = rgb(0xD9A44A);
    amber_bright = rgb(0xEFCB8B);
    amber_line = rgba(0xD9A44A66);
    amber_wash = rgba(0xD9A44A1A);

    red = rgb(0xD0574C);
    red_wash = rgba(0xD0574C1F);
}

pub fn vertical_gradient(top_color: Rgba, bottom_color: Rgba) -> Background {
    linear_gradient(
        180.,
        linear_color_stop(top_color, 0.),
        linear_color_stop(bottom_color, 1.),
    )
}

pub fn from_device_color(color: Rgb) -> Rgba {
    rgb(u32::from_be_bytes([0, color.red, color.green, color.blue]))
}
