use std::sync::OnceLock;

use gpui::{App, SharedString};

const MONO_STACK: [&str; 4] = [
    "TX-02",
    "Berkeley Mono",
    "JetBrains Mono",
    "DejaVu Sans Mono",
];
const SANS_STACK: [&str; 4] = ["IBM Plex Sans", "Fira Sans", "DejaVu Sans", "sans-serif"];

struct Fonts {
    mono: SharedString,
    sans: SharedString,
}

static FONTS: OnceLock<Fonts> = OnceLock::new();

pub fn mono_font() -> SharedString {
    FONTS
        .get()
        .map_or_else(|| MONO_STACK[0].into(), |fonts| fonts.mono.clone())
}

pub fn sans_font() -> SharedString {
    FONTS
        .get()
        .map_or_else(|| SANS_STACK[0].into(), |fonts| fonts.sans.clone())
}

/// GPUI takes one family per element and falls back to the platform default, a serif,
/// when the name does not match exactly. So each stack is resolved once here.
pub fn resolve(app_context: &App) {
    let installed = app_context.text_system().all_font_names();
    let fonts = Fonts {
        mono: pick_family(&installed, &MONO_STACK, "mono"),
        sans: pick_family(&installed, &SANS_STACK, "sans"),
    };

    tracing::info!(mono = %fonts.mono, sans = %fonts.sans, "resolved font stacks");
    let _ = FONTS.set(fonts);
}

/// Exact names first, then variants such as "IBM Plex Sans Text", then any family of
/// the right class.
fn pick_family(installed: &[String], stack: &[&'static str], class_hint: &str) -> SharedString {
    let normalize = |name: &str| name.to_lowercase().replace([' ', '-', '_'], "");
    let find = |matches: &dyn Fn(&str) -> bool| {
        installed
            .iter()
            .find(|family| matches(&normalize(family)))
            .cloned()
    };

    let exact = || {
        stack
            .iter()
            .find_map(|wanted| find(&|family| family == normalize(wanted)))
    };
    let variant = || {
        stack
            .iter()
            .find_map(|wanted| find(&|family| family.contains(&normalize(wanted))))
    };

    exact()
        .or_else(variant)
        .or_else(|| find(&|family| family.contains(class_hint)))
        .map_or_else(|| stack[stack.len() - 1].into(), SharedString::from)
}
