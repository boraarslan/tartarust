//! Blocking client for the daemon's socket: one JSON request and one JSON reply per
//! connection. Callers run it on a background thread.

use std::fmt;
use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use tartarust_ipc::{
    AnalogState, DaemonStatus, DeviceInfo, Macro, Profile, ProfileSummary, Request, Response,
    socket_path,
};

/// A daemon that accepts a connection and then hangs must not hold a background thread.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Transport(String),
    Rejected(String),
    UnexpectedReply(String),
}

impl Error {
    pub fn reached_daemon(&self) -> bool {
        !matches!(self, Error::Transport(_))
    }

    fn transport(stage: &str, error: impl fmt::Display) -> Self {
        Error::Transport(format!("{stage}: {error}"))
    }

    fn from_io(stage: &str, error: io::Error) -> Self {
        // This is how a blocking socket reports an expired timeout.
        if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
            Error::Transport(format!(
                "daemon did not reply within {}s",
                REPLY_TIMEOUT.as_secs()
            ))
        } else {
            Error::transport(stage, error)
        }
    }

    fn from_reply(request_name: &str, reply: Response) -> Self {
        match reply {
            Response::Error { message } => Error::Rejected(message),
            other => Error::UnexpectedReply(format!(
                "{request_name}: unexpected daemon reply: {other:?}"
            )),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Transport(message)
            | Error::Rejected(message)
            | Error::UnexpectedReply(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

/// A refusal is `Ok(Response::Error)`. `Err` always means the daemon was not reached.
pub fn send(request: &Request) -> Result<Response, Error> {
    send_to(&socket_path(), request)
}

fn send_to(socket: &Path, request: &Request) -> Result<Response, Error> {
    let stream = UnixStream::connect(socket)
        .map_err(|error| Error::transport(&format!("connect {}", socket.display()), error))?;
    stream
        .set_write_timeout(Some(REPLY_TIMEOUT))
        .map_err(|error| Error::transport("set write timeout", error))?;
    stream
        .set_read_timeout(Some(REPLY_TIMEOUT))
        .map_err(|error| Error::transport("set read timeout", error))?;

    let mut line =
        serde_json::to_string(request).map_err(|error| Error::transport("encode", error))?;
    line.push('\n');
    let mut writer = &stream;
    writer
        .write_all(line.as_bytes())
        .and_then(|()| writer.flush())
        .map_err(|error| Error::from_io("write", error))?;

    let mut reply = String::new();
    let bytes_read = BufReader::new(&stream)
        .read_line(&mut reply)
        .map_err(|error| Error::from_io("read", error))?;
    if bytes_read == 0 {
        return Err(Error::Transport(
            "daemon closed connection without replying".into(),
        ));
    }

    serde_json::from_str(reply.trim_end()).map_err(|error| Error::transport("decode", error))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub status: DaemonStatus,
    pub profiles: Vec<ProfileSummary>,
    pub active_profile: usize,
    pub profile: Profile,
    /// `None` when the daemon did not answer, so the previous value should stay.
    pub device: Option<DeviceInfo>,
    /// Names only, without steps. `None` when the daemon did not answer.
    pub macros: Option<Vec<Macro>>,
}

/// The daemon can die between two of these requests. Status and profiles are required,
/// so that a partial load never presents old or mock profiles as live.
pub fn load_snapshot() -> Result<Snapshot, Error> {
    load_snapshot_from(&socket_path())
}

fn load_snapshot_from(socket: &Path) -> Result<Snapshot, Error> {
    let status = match send_to(socket, &Request::GetStatus)? {
        Response::Status(status) => status,
        other => return Err(Error::from_reply("GetStatus", other)),
    };
    let listing = match send_to(socket, &Request::ListProfiles)? {
        Response::Profiles(listing) => listing,
        other => return Err(Error::from_reply("ListProfiles", other)),
    };
    let profile_request = Request::GetProfile {
        name: status.active_profile.clone(),
    };
    let profile = match send_to(socket, &profile_request)? {
        Response::Profile(profile) => profile,
        other => return Err(Error::from_reply("GetProfile", other)),
    };

    let device = match send_to(socket, &Request::GetDeviceInfo) {
        Ok(Response::DeviceInfo(device)) => Some(device),
        other => {
            tracing::warn!("GetDeviceInfo failed: {other:?}");
            None
        }
    };
    let macros = match send_to(socket, &Request::ListMacros) {
        Ok(Response::Macros { names }) => {
            Some(names.into_iter().map(macro_without_steps).collect())
        }
        other => {
            tracing::warn!("ListMacros failed: {other:?}");
            None
        }
    };

    let active_profile = listing
        .profiles
        .iter()
        .position(|profile| profile.name == listing.active)
        .unwrap_or(0);
    Ok(Snapshot {
        status,
        profiles: listing.profiles,
        active_profile,
        profile,
        device,
        macros,
    })
}

fn macro_without_steps(name: String) -> Macro {
    Macro {
        name,
        steps: Vec::new(),
    }
}

pub fn get_macro(name: &str) -> Result<Macro, Error> {
    get_macro_from(&socket_path(), name)
}

fn get_macro_from(socket: &Path, name: &str) -> Result<Macro, Error> {
    let request = Request::GetMacro {
        name: name.to_owned(),
    };
    match send_to(socket, &request)? {
        Response::Macro(body) => Ok(body),
        other => Err(Error::from_reply("GetMacro", other)),
    }
}

/// Polled many times a second, so failures are not logged.
pub fn get_analog_state() -> Option<AnalogState> {
    get_analog_state_from(&socket_path())
}

fn get_analog_state_from(socket: &Path) -> Option<AnalogState> {
    match send_to(socket, &Request::GetAnalogState) {
        Ok(Response::AnalogState(state)) => Some(state),
        _ => None,
    }
}

pub fn changes_config(request: &Request) -> bool {
    matches!(
        request,
        Request::CreateProfile { .. }
            | Request::DuplicateProfile { .. }
            | Request::RenameProfile { .. }
            | Request::DeleteProfile { .. }
            | Request::SetProfileLinkedApp { .. }
            | Request::SetDefaultProfile { .. }
            | Request::SetThumbAxisMode { .. }
            | Request::SetBind { .. }
            | Request::SetLighting { .. }
            | Request::SetBrightness { .. }
            | Request::SaveMacro { .. }
            | Request::DeleteMacro { .. }
            | Request::SetAutoSwitch { .. }
            | Request::SetActuation { .. }
    )
}

#[cfg(test)]
mod tests;
