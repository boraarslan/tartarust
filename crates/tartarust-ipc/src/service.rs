//! The daemon as a systemd user service. Only systemd starts it, so that it runs from login on and
//! does not end with the program that asked for it.

use std::fmt;
use std::io;
use std::process::Command;

pub const UNIT_NAME: &str = "tartarust.service";

/// `systemctl` exits with this for a unit that does not exist.
const NOT_INSTALLED_STATUS: i32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAction {
    Start,
    Restart,
    /// From the next login on.
    Enable,
}

impl ServiceAction {
    fn as_str(self) -> &'static str {
        match self {
            ServiceAction::Start => "start",
            ServiceAction::Restart => "restart",
            ServiceAction::Enable => "enable",
        }
    }
}

#[derive(Debug)]
pub enum ServiceError {
    NotInstalled,
    NoSystemctl(io::Error),
    Failed(String),
}

impl fmt::Display for ServiceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServiceError::NotInstalled => {
                formatter.write_str("the service is not installed: run `tartarust service install`")
            }
            ServiceError::NoSystemctl(error) => write!(formatter, "cannot run systemctl: {error}"),
            ServiceError::Failed(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for ServiceError {}

pub fn control(action: ServiceAction) -> Result<(), ServiceError> {
    systemctl(&[action.as_str(), UNIT_NAME])
}

/// Makes systemd read a new or changed unit file.
pub fn reload_units() -> Result<(), ServiceError> {
    systemctl(&["daemon-reload"])
}

pub fn is_active() -> bool {
    systemctl(&["is-active", "--quiet", UNIT_NAME]).is_ok()
}

fn systemctl(arguments: &[&str]) -> Result<(), ServiceError> {
    let output = Command::new("systemctl")
        .arg("--user")
        .args(arguments)
        .output()
        .map_err(ServiceError::NoSystemctl)?;
    if output.status.success() {
        return Ok(());
    }
    if output.status.code() == Some(NOT_INSTALLED_STATUS) {
        return Err(ServiceError::NotInstalled);
    }
    let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(ServiceError::Failed(message))
}
