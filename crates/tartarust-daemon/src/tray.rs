use std::path::{Path, PathBuf};
use std::sync::Arc;

use ksni::{Tray, TrayMethods};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

use tartarust_ipc::{DaemonState, KeypadPresence, Settings};

use crate::services::ServiceRequest;

const UI_BINARY_NAME: &str = "tartarust-ui";

pub struct TartarusTray {
    quit_sender: UnboundedSender<()>,
    service_sender: UnboundedSender<ServiceRequest>,
    summary: String,
}

impl TartarusTray {
    fn open_ui(&self) {
        let current_executable = std::env::current_exe().ok();
        let binary = resolve_ui_binary(current_executable.as_deref(), Path::is_file);
        let command_line = vec![binary.display().to_string()];
        let _ = self
            .service_sender
            .send(ServiceRequest::LaunchProgram(command_line));
    }
}

impl Tray for TartarusTray {
    fn id(&self) -> String {
        "tartarust".into()
    }

    fn title(&self) -> String {
        "tartarust".into()
    }

    fn icon_name(&self) -> String {
        "input-gaming".into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "tartarust".into(),
            description: self.summary.clone(),
            icon_name: "input-gaming".into(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _position_x: i32, _position_y: i32) {
        self.open_ui();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: "Open UI".into(),
                icon_name: "input-gaming".into(),
                activate: Box::new(|tray: &mut Self| tray.open_ui()),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|tray: &mut Self| {
                    // Not process::exit: the daemon's shutdown path has to release
                    // the grab and leave DRIVER mode.
                    let _ = tray.quit_sender.send(());
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// The first problem, or else what the keys do now.
fn summary(state: &DaemonState) -> String {
    match (&state.settings, state.problems.first()) {
        (Settings::Invalid { reason, .. }, _) => format!("The config file is broken: {reason}"),
        (_, Some(problem)) => problem.to_string(),
        (_, None) => {
            let keypad = match state.keypad.presence {
                KeypadPresence::Attached => format!("Profile {}", state.active_profile),
                KeypadPresence::KeyHeld | KeypadPresence::Absent => "No keypad".into(),
            };
            match state.unsaved.is_empty() {
                true => keypad,
                false => format!("{keypad}, unsaved edits"),
            }
        }
    }
}

/// Runs as long as the daemon. The daemon also works without a tray.
pub async fn run(
    quit_sender: UnboundedSender<()>,
    service_sender: UnboundedSender<ServiceRequest>,
    mut state: watch::Receiver<Arc<DaemonState>>,
) {
    let tray = TartarusTray {
        quit_sender,
        service_sender,
        summary: summary(&state.borrow_and_update()),
    };
    // Without `assume_sni_available`, starting before the desktop's tray host
    // would fail the spawn instead of showing the icon once the host appears.
    let handle = match tray.assume_sni_available(true).spawn().await {
        Ok(handle) => handle,
        Err(error) => {
            tracing::warn!(
                ?error,
                "could not start the system tray (no D-Bus session bus?); continuing headless"
            );
            return;
        }
    };
    tracing::info!("system tray registered (StatusNotifierItem)");

    // Dropping the handle would take the icon away.
    while state.changed().await.is_ok() {
        let summary = summary(&state.borrow_and_update());
        handle.update(|tray| tray.summary = summary).await;
    }
}

fn resolve_ui_binary(current_executable: Option<&Path>, exists: impl Fn(&Path) -> bool) -> PathBuf {
    if let Some(executable) = current_executable
        && let Some(directory) = executable.parent()
    {
        let sibling = directory.join(UI_BINARY_NAME);
        if exists(&sibling) {
            return sibling;
        }
    }
    PathBuf::from(UI_BINARY_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_sibling_when_present() {
        let executable = Path::new("/opt/tartarust/bin/tartarust-daemon");
        let resolved = resolve_ui_binary(Some(executable), |candidate| {
            candidate == Path::new("/opt/tartarust/bin/tartarust-ui")
        });
        assert_eq!(resolved, PathBuf::from("/opt/tartarust/bin/tartarust-ui"));
    }

    #[test]
    fn falls_back_to_bare_name_when_sibling_absent() {
        let executable = Path::new("/usr/bin/tartarust-daemon");
        let resolved = resolve_ui_binary(Some(executable), |_| false);
        assert_eq!(resolved, PathBuf::from(UI_BINARY_NAME));
    }

    #[test]
    fn falls_back_to_bare_name_when_exe_unknown() {
        let resolved = resolve_ui_binary(None, |_| true);
        assert_eq!(resolved, PathBuf::from(UI_BINARY_NAME));
    }
}
