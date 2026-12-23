use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use ksni::{Tray, TrayMethods};
use tokio::sync::mpsc::UnboundedSender;

const UI_BINARY_NAME: &str = "tartarust-ui";

pub struct TartarusTray {
    quit_sender: UnboundedSender<()>,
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
            description: "Razer Tartarus Pro daemon".into(),
            icon_name: "input-gaming".into(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _position_x: i32, _position_y: i32) {
        launch_ui();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: "Open UI".into(),
                icon_name: "input-gaming".into(),
                activate: Box::new(|_tray: &mut Self| launch_ui()),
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

/// The tray is optional: `None` means the daemon runs without it.
pub async fn spawn(quit_sender: UnboundedSender<()>) -> Option<ksni::Handle<TartarusTray>> {
    let tray = TartarusTray { quit_sender };
    // Without `assume_sni_available`, starting before the desktop's tray host
    // would fail the spawn instead of showing the icon once the host appears.
    match tray.assume_sni_available(true).spawn().await {
        Ok(handle) => {
            tracing::info!("system tray registered (StatusNotifierItem)");
            Some(handle)
        }
        Err(error) => {
            tracing::warn!(
                ?error,
                "could not start the system tray (no D-Bus session bus?); continuing headless"
            );
            None
        }
    }
}

fn launch_ui() {
    let binary_path = ui_binary_path();
    let mut command = Command::new(&binary_path);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // Its own process group, so Ctrl-C on the daemon does not also kill the UI.
    use std::os::unix::process::CommandExt;
    command.process_group(0);

    match command.spawn() {
        Ok(mut child) => {
            tracing::info!(pid = child.id(), binary = %binary_path.display(), "launched tartarust-ui from tray");
            // std does not reap on drop, so an unwaited child stays a zombie.
            let reaper = thread::Builder::new()
                .name("tartarust-reap".into())
                .spawn(move || {
                    let _ = child.wait();
                });
            if let Err(error) = reaper {
                tracing::error!(?error, "failed to spawn reaper thread");
            }
        }
        Err(error) => {
            tracing::error!(?error, binary = %binary_path.display(), "failed to launch tartarust-ui from tray");
        }
    }
}

fn ui_binary_path() -> PathBuf {
    resolve_ui_binary(std::env::current_exe().ok().as_deref(), |candidate| {
        candidate.is_file()
    })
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
