use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Subcommand;

use tartarust_ipc::Problem;
use tartarust_ipc::client::{Client, ConnectError};
use tartarust_ipc::service::{self, ServiceAction, UNIT_NAME};

use crate::Daemon;

const UNIT_TEMPLATE: &str = include_str!("../../../docs/packaging/tartarust.service");
const DAEMON_PLACEHOLDER: &str = "@DAEMON@";

#[derive(Debug, Subcommand)]
pub enum ServiceCommand {
    /// Start the daemon now and at every login. Run it again after an update.
    Install,
    /// Restart the daemon.
    Restart,
}

pub fn run(command: ServiceCommand) -> Result<()> {
    let socket = tartarust_ipc::socket_path().context("finding the daemon's socket")?;
    let connection = Client::connect(&socket).map(Daemon);
    let is_running = !matches!(connection, Err(ConnectError::Unreachable(_)));
    if is_running && !service::is_active() {
        bail!(
            "a daemon runs outside of the service. Quit it from its tray icon, then run this again"
        );
    }
    let warning = match connection {
        Ok(mut daemon) => {
            let state = daemon.state()?;
            let is_edited = state.problems.contains(&Problem::ConfigEditedByHand);
            (is_edited && !state.unsaved.is_empty()).then_some(
                "The config file was changed by hand. A restart uses it and puts the unsaved edits \
                 into a copy.",
            )
        }
        Err(ConnectError::OutdatedDaemon { keeps_edits: false }) => Some(
            "The daemon is older than this program. If it has unsaved edits, a restart discards \
             them.",
        ),
        Err(
            ConnectError::Unreachable(_)
            | ConnectError::OutdatedDaemon { keeps_edits: true }
            | ConnectError::OutdatedClient,
        ) => None,
    };
    if let Some(warning) = warning
        && !confirm(warning)?
    {
        bail!("nothing was changed");
    }

    if let ServiceCommand::Install = command {
        let daemon = crate::sibling_daemon()
            .context("tartarust-daemon has to be in the same directory as tartarust")?;
        let path = unit_path()?;
        std::fs::create_dir_all(path.parent().expect("a file in a directory"))
            .and_then(|()| std::fs::write(&path, unit_text(&daemon)))
            .with_context(|| format!("writing {}", path.display()))?;
        println!("Wrote {}", path.display());
        service::reload_units()?;
        service::control(ServiceAction::Enable)?;
    }
    service::control(ServiceAction::Restart)?;
    println!("The daemon runs. Its log: journalctl --user -u {UNIT_NAME}");
    Ok(())
}

fn confirm(warning: &str) -> Result<bool> {
    print!("{warning} Go on? [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(answer.trim().eq_ignore_ascii_case("y"))
}

fn unit_path() -> Result<PathBuf> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .context("HOME is not set")?;
    Ok(config_home.join("systemd/user").join(UNIT_NAME))
}

/// The path stands in quotes, where systemd still replaces `%` and reads escapes.
fn unit_text(daemon: &Path) -> String {
    let escaped = daemon
        .display()
        .to_string()
        .replace('\\', r"\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    UNIT_TEMPLATE.replace(DAEMON_PLACEHOLDER, &escaped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unit_runs_and_cleans_up_after_the_given_daemon() {
        let unit = unit_text(Path::new("/home/some one/100%/tartarust-daemon"));
        let lines: Vec<&str> = unit.lines().collect();
        assert!(lines.contains(&r#"ExecStart="/home/some one/100%%/tartarust-daemon" run"#));
        assert!(
            lines.contains(
                &r#"ExecStopPost=-"/home/some one/100%%/tartarust-daemon" restore-normal"#
            )
        );
        assert!(!unit.contains(DAEMON_PLACEHOLDER));
    }
}
