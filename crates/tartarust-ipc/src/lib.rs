//! Messages are newline-delimited JSON over a Unix domain socket, tagged by `kind`.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[cfg(feature = "bundle")]
pub mod bundle;
pub mod model;
pub mod service;

pub use model::{
    BindAction, DeviceInfo, Effect, Layer, LightingState, Macro, MacroStep, PROFILE_EXPORT_FORMAT,
    PROFILE_EXPORT_VERSION, Profile, ProfileExport, Rgb, ThumbAxisMode, WaveDirection,
    referenced_macro_names,
};

/// The version and the commit it was built from.
pub const BUILD_VERSION: &str = env!("TARTARUST_BUILD_VERSION");

/// Bump on any breaking change to `Request` or `Response`.
pub const PROTOCOL_VERSION: u32 = 0;

/// An empty `XDG_RUNTIME_DIR` counts as unset, otherwise the daemon and its clients would resolve a
/// relative socket path against different working directories.
pub fn default_socket_path() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|value| !value.is_empty())
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    runtime.join("tartarust.sock")
}

/// The daemon and every client must resolve the socket through this so they cannot disagree.
pub fn socket_path() -> PathBuf {
    match std::env::var_os("TARTARUST_SOCKET").filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => default_socket_path(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Request {
    Ping,
    GetStatus,

    GetDeviceInfo,
    GetKeyDelays,

    ListProfiles,
    GetProfile {
        name: String,
    },
    CreateProfile {
        name: String,
    },
    /// The app link is not copied: two profiles linked to one app would make auto-switch ambiguous.
    DuplicateProfile {
        #[serde(rename = "from")]
        source_name: String,
        #[serde(rename = "to")]
        new_name: String,
    },
    RenameProfile {
        #[serde(rename = "from")]
        current_name: String,
        #[serde(rename = "to")]
        new_name: String,
    },
    /// The active profile and the last profile cannot be deleted.
    DeleteProfile {
        name: String,
    },
    SwitchProfile {
        name: String,
    },
    SetProfileLinkedApp {
        name: String,
        linked_app: Option<String>,
    },
    SetDefaultProfile {
        name: String,
    },
    /// Edits apply live but are session-only until this request, which writes the whole config. `name`
    /// is advisory.
    SaveProfile {
        name: Option<String>,
    },
    /// The daemon replies `Ack` before it exits. Respawning it is the caller's job.
    Shutdown,
    /// Reverts to the last saved config and re-applies it to the device. If the active profile was
    /// never saved, the saved default profile is activated.
    DiscardChanges,
    SetThumbAxisMode {
        profile: String,
        mode: ThumbAxisMode,
    },
    ExportProfile {
        name: String,
    },
    /// Atomic: a name collision without `overwrite`, a conflicting same-name macro or an unknown bind
    /// key rejects the whole import. A `linked_app` that another profile already claims is cleared.
    /// Session-only until `SaveProfile`.
    ImportProfile {
        profile: Profile,
        macros: Vec<Macro>,
        rename: Option<String>,
        overwrite: bool,
    },

    SetBind {
        profile: String,
        layer: Layer,
        #[serde(rename = "key")]
        key_name: String,
        /// `None` removes the bind, so the key passes through.
        action: Option<BindAction>,
    },

    /// `None` means the active profile.
    GetLighting {
        profile: Option<String>,
    },
    /// `None` means the active profile.
    SetLighting {
        profile: Option<String>,
        lighting: LightingState,
    },
    SetBrightness {
        level: u8,
    },

    ListMacros,
    GetMacro {
        name: String,
    },
    SaveMacro {
        r#macro: Macro,
    },
    DeleteMacro {
        name: String,
    },

    SetAutoSwitch {
        enabled: bool,
    },

    GetAnalogState,
    /// Session-only until `SaveProfile`.
    SetActuation {
        /// Analog byte index, below 23; anything else is rejected.
        index: u8,
        actuation_point: u8,
        /// Keep below `actuation_point` for hysteresis.
        release_point: u8,
        /// Requires `second_action`, and the reverse.
        second_actuation_point: Option<u8>,
        /// An evdev `KEY_*` name, not an action: whatever is bound to that key runs.
        second_action: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    Pong,
    Status(DaemonStatus),
    Ack,
    DeviceInfo(DeviceInfo),
    KeyDelays(KeyDelays),
    Profiles(ProfileList),
    Profile(Profile),
    ProfileExport(ProfileExport),
    Lighting(LightingState),
    /// A struct variant because serde cannot serialize an internally tagged newtype variant that
    /// wraps a sequence.
    Macros {
        names: Vec<String>,
    },
    Macro(Macro),
    AnalogState(AnalogState),
    Error {
        message: String,
    },
}

/// How long keys took from being read to being written to the virtual keyboard, since the
/// daemon started. The median and the percentile are upper bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyDelays {
    pub measured_keys: u64,
    pub median_microseconds: u64,
    pub percentile_99_microseconds: u64,
    pub slowest_microseconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalogState {
    /// True while DRIVER mode is held, not only while frames arrive: the device is silent when keys
    /// are steady.
    pub analog_active: bool,
    /// The last frame, held while the device is idle. Empty when not in analog mode.
    pub pressures: Vec<u8>,
    pub keys: Vec<AnalogKeyConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalogKeyConfig {
    pub index: u8,
    #[serde(rename = "key")]
    pub key_name: String,
    pub actuation_point: u8,
    pub release_point: u8,
    pub second_actuation_point: Option<u8>,
    /// An evdev `KEY_*` name, not an action. Present exactly when `second_actuation_point` is.
    pub second_action: Option<String>,
}

pub const DEFAULT_ACTUATION_POINT: u8 = 0x60;
pub const DEFAULT_RELEASE_POINT: u8 = 0x50;

impl AnalogKeyConfig {
    pub fn is_custom(&self) -> bool {
        self.actuation_point != DEFAULT_ACTUATION_POINT
            || self.release_point != DEFAULT_RELEASE_POINT
            || self.second_actuation_point.is_some()
            || self.second_action.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub protocol_version: u32,
    pub daemon_version: String,
    pub device_connected: bool,
    pub active_profile: String,
    pub default_profile: String,
    pub auto_switch: bool,
    #[serde(default)]
    pub unsaved_changes: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileList {
    pub profiles: Vec<ProfileSummary>,
    pub active: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub name: String,
    pub linked_app: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Clients depend on these exact wire forms.
    #[test]
    fn frozen_variants_have_stable_wire_form() {
        assert_eq!(
            serde_json::to_string(&Request::Ping).unwrap(),
            r#"{"kind":"ping"}"#
        );
        assert_eq!(
            serde_json::to_string(&Request::GetStatus).unwrap(),
            r#"{"kind":"get_status"}"#
        );
        assert_eq!(
            serde_json::to_string(&Response::Pong).unwrap(),
            r#"{"kind":"pong"}"#
        );
        assert_eq!(
            serde_json::to_string(&Response::Error {
                message: "x".into()
            })
            .unwrap(),
            r#"{"kind":"error","message":"x"}"#
        );
    }

    fn sample_requests() -> Vec<Request> {
        // A new variant fails to compile here. Add it to the list below as well.
        fn _exhaustive(request: &Request) {
            match request {
                Request::Ping
                | Request::GetStatus
                | Request::GetDeviceInfo
                | Request::GetKeyDelays
                | Request::ListProfiles
                | Request::GetProfile { .. }
                | Request::CreateProfile { .. }
                | Request::DuplicateProfile { .. }
                | Request::RenameProfile { .. }
                | Request::DeleteProfile { .. }
                | Request::SwitchProfile { .. }
                | Request::SetProfileLinkedApp { .. }
                | Request::SetDefaultProfile { .. }
                | Request::SaveProfile { .. }
                | Request::Shutdown
                | Request::DiscardChanges
                | Request::SetThumbAxisMode { .. }
                | Request::ExportProfile { .. }
                | Request::ImportProfile { .. }
                | Request::SetBind { .. }
                | Request::GetLighting { .. }
                | Request::SetLighting { .. }
                | Request::SetBrightness { .. }
                | Request::ListMacros
                | Request::GetMacro { .. }
                | Request::SaveMacro { .. }
                | Request::DeleteMacro { .. }
                | Request::SetAutoSwitch { .. }
                | Request::GetAnalogState
                | Request::SetActuation { .. } => {}
            }
        }
        vec![
            Request::Ping,
            Request::GetStatus,
            Request::GetDeviceInfo,
            Request::GetKeyDelays,
            Request::ListProfiles,
            Request::GetProfile { name: "fps".into() },
            Request::CreateProfile { name: "fps".into() },
            Request::DuplicateProfile {
                source_name: "fps".into(),
                new_name: "fps (copy)".into(),
            },
            Request::RenameProfile {
                current_name: "a".into(),
                new_name: "b".into(),
            },
            Request::DeleteProfile { name: "fps".into() },
            Request::SwitchProfile { name: "fps".into() },
            Request::SetProfileLinkedApp {
                name: "fps".into(),
                linked_app: Some("steam".into()),
            },
            Request::SetDefaultProfile { name: "fps".into() },
            Request::SaveProfile {
                name: Some("fps".into()),
            },
            Request::Shutdown,
            Request::DiscardChanges,
            Request::SetThumbAxisMode {
                profile: "fps".into(),
                mode: ThumbAxisMode::Four,
            },
            Request::ExportProfile { name: "fps".into() },
            Request::ImportProfile {
                profile: Profile::new("fps"),
                macros: vec![Macro {
                    name: "m".into(),
                    steps: vec![MacroStep::Delay { milliseconds: 10 }],
                }],
                rename: Some("fps (imported)".into()),
                overwrite: true,
            },
            Request::SetBind {
                profile: "default".into(),
                layer: Layer::Hypershift,
                key_name: "KEY_A".into(),
                action: Some(BindAction::Key {
                    keys: vec!["KEY_LEFTCTRL".into(), "KEY_C".into()],
                }),
            },
            Request::GetLighting { profile: None },
            Request::SetLighting {
                profile: Some("fps".into()),
                lighting: LightingState::default(),
            },
            Request::SetBrightness { level: 128 },
            Request::ListMacros,
            Request::GetMacro { name: "m".into() },
            Request::SaveMacro {
                r#macro: Macro {
                    name: "m".into(),
                    steps: vec![MacroStep::Press {
                        key_name: "KEY_A".into(),
                    }],
                },
            },
            Request::DeleteMacro { name: "m".into() },
            Request::SetAutoSwitch { enabled: false },
            Request::GetAnalogState,
            Request::SetActuation {
                index: 5,
                actuation_point: 0x60,
                release_point: 0x50,
                second_actuation_point: Some(0xC0),
                second_action: Some("KEY_LEFTSHIFT".into()),
            },
        ]
    }

    fn sample_responses() -> Vec<Response> {
        fn _exhaustive(response: &Response) {
            match response {
                Response::Pong
                | Response::Status(_)
                | Response::Ack
                | Response::DeviceInfo(_)
                | Response::KeyDelays(_)
                | Response::Profiles(_)
                | Response::Profile(_)
                | Response::ProfileExport(_)
                | Response::Lighting(_)
                | Response::Macros { .. }
                | Response::Macro(_)
                | Response::AnalogState(_)
                | Response::Error { .. } => {}
            }
        }
        vec![
            Response::Pong,
            Response::Status(DaemonStatus {
                protocol_version: PROTOCOL_VERSION,
                daemon_version: "0.0.0".into(),
                device_connected: true,
                active_profile: "default".into(),
                default_profile: "default".into(),
                auto_switch: true,
                unsaved_changes: false,
            }),
            Response::Ack,
            Response::DeviceInfo(DeviceInfo {
                firmware: Some("1.5".into()),
                serial: Some("SN123".into()),
                connected: true,
            }),
            Response::KeyDelays(KeyDelays {
                measured_keys: 4,
                median_microseconds: 16,
                percentile_99_microseconds: 32,
                slowest_microseconds: 40,
            }),
            Response::Profiles(ProfileList {
                profiles: vec![ProfileSummary {
                    name: "default".into(),
                    linked_app: Some("brave-browser".into()),
                }],
                active: "default".into(),
            }),
            Response::Profile(Profile::new("default")),
            Response::ProfileExport(ProfileExport::new(
                Profile::new("fps"),
                vec![Macro {
                    name: "m".into(),
                    steps: vec![MacroStep::Press {
                        key_name: "KEY_A".into(),
                    }],
                }],
            )),
            Response::Lighting(LightingState::default()),
            Response::Macros {
                names: vec!["m1".into(), "m2".into()],
            },
            Response::Macro(Macro {
                name: "m1".into(),
                steps: vec![MacroStep::Press {
                    key_name: "KEY_A".into(),
                }],
            }),
            Response::AnalogState(AnalogState {
                analog_active: true,
                pressures: vec![0, 0, 0x60, 0, 0xC0],
                keys: vec![AnalogKeyConfig {
                    index: 2,
                    key_name: "KEY_Q".into(),
                    actuation_point: 0x60,
                    release_point: 0x50,
                    second_actuation_point: Some(0xC0),
                    second_action: Some("KEY_LEFTSHIFT".into()),
                }],
            }),
            Response::Error {
                message: "x".into(),
            },
        ]
    }

    #[test]
    fn every_variant_serializes_roundtrips_and_is_newline_free() {
        // A newline is the wire framing delimiter.
        for request in sample_requests() {
            let json = serde_json::to_string(&request)
                .unwrap_or_else(|error| panic!("Request {request:?} failed to serialize: {error}"));
            assert!(
                !json.contains('\n'),
                "Request {request:?} serialized with a newline"
            );
            let decoded: Request = serde_json::from_str(&json).unwrap();
            assert_eq!(request, decoded, "Request roundtrip mismatch: {json}");
        }

        for response in sample_responses() {
            let json = serde_json::to_string(&response).unwrap_or_else(|error| {
                panic!("Response {response:?} failed to serialize: {error}")
            });
            assert!(
                !json.contains('\n'),
                "Response {response:?} serialized with a newline"
            );
            let decoded: Response = serde_json::from_str(&json).unwrap();
            assert_eq!(response, decoded, "Response roundtrip mismatch: {json}");
        }
    }

    #[test]
    fn macros_response_serializes() {
        let response = Response::Macros {
            names: vec!["a".into(), "b".into()],
        };
        let json = serde_json::to_string(&response).expect("Macros must serialize");
        assert_eq!(json, r#"{"kind":"macros","names":["a","b"]}"#);
        assert_eq!(serde_json::from_str::<Response>(&json).unwrap(), response);
    }
}
