//! Runs before the window opens. A failure here only logs: the UI has to come up even
//! without a home directory, a writable disk or a daemon.

mod entry;
mod exec_line;

use std::path::PathBuf;

pub use entry::{ensure_desktop_integration, install_desktop_cli};

/// Also the Wayland `app_id` and the desktop entry's file name. Desktops match a window
/// to its entry by these, so a difference costs the icon and the dock grouping.
pub const WM_CLASS: &str = "tartarust-ui";

const PRODUCT_NAME: &str = "tartarust";

/// The headless harness sets this: a daemon started there would grab the real keypad.
pub fn may_start_daemon() -> bool {
    !is_set("TARTARUST_UI_NO_AUTOSTART")
}

/// The headless harness sets this to show every screen without a daemon.
pub fn uses_sample_data() -> bool {
    is_set("TARTARUST_UI_SAMPLE_DATA")
}

fn is_set(variable: &str) -> bool {
    std::env::var_os(variable).is_some_and(|value| value == "1")
}

/// The XDG specification treats a relative value as unset.
fn xdg_directory(variable: &str, default_under_home: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(default_under_home))
        })
}
