use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::thread::JoinHandle;

use tartarust_ipc::{
    AnalogKeyConfig, BindAction, Effect, Layer, LightingState, MacroStep, PROTOCOL_VERSION,
    ProfileList,
};

use super::*;

/// A socket path of its own per test, so they can run in parallel.
struct TestSocket(PathBuf);

impl TestSocket {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "tartarust-test-{}-{label}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        Self(path)
    }

    fn listen(&self) -> UnixListener {
        UnixListener::bind(&self.0).unwrap()
    }
}

impl Drop for TestSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn read_request_line(stream: &UnixStream) -> String {
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    line
}

fn reply(mut stream: &UnixStream, response: &Response) {
    let mut line = serde_json::to_string(response).unwrap();
    line.push('\n');
    stream.write_all(line.as_bytes()).unwrap();
}

fn serve(listener: UnixListener, connection_count: usize) -> JoinHandle<()> {
    std::thread::spawn(move || serve_connections(&listener, connection_count))
}

fn serve_connections(listener: &UnixListener, connection_count: usize) {
    for _ in 0..connection_count {
        let (stream, _) = listener.accept().unwrap();
        let request = serde_json::from_str(read_request_line(&stream).trim_end()).unwrap();
        reply(&stream, &canned_response(request));
    }
}

fn canned_response(request: Request) -> Response {
    match request {
        Request::GetStatus => Response::Status(DaemonStatus {
            protocol_version: PROTOCOL_VERSION,
            daemon_version: "test".into(),
            device_connected: true,
            active_profile: "Live".into(),
            default_profile: "Live".into(),
            auto_switch: false,
            unsaved_changes: false,
        }),
        Request::ListProfiles => Response::Profiles(ProfileList {
            profiles: vec![
                ProfileSummary {
                    name: "Live".into(),
                    linked_app: Some("game.exe".into()),
                },
                ProfileSummary {
                    name: "Other".into(),
                    linked_app: None,
                },
            ],
            active: "Live".into(),
        }),
        Request::GetProfile { name } => {
            let mut profile = Profile::new(name);
            profile.lighting = LightingState {
                effect: Effect::Spectrum,
                brightness: 200,
            };
            Response::Profile(profile)
        }
        Request::GetDeviceInfo => Response::DeviceInfo(DeviceInfo {
            firmware: Some("9.9".into()),
            serial: Some("SERIAL123".into()),
            connected: true,
        }),
        Request::ListMacros => Response::Macros {
            names: vec!["M1".into(), "M2".into()],
        },
        Request::GetMacro { name } => Response::Macro(Macro {
            name,
            steps: vec![
                MacroStep::Press {
                    key_name: "KEY_R".into(),
                },
                MacroStep::Delay { milliseconds: 25 },
                MacroStep::Release {
                    key_name: "KEY_R".into(),
                },
            ],
        }),
        Request::GetAnalogState => Response::AnalogState(AnalogState {
            analog_active: true,
            pressures: vec![0, 0, 0x90],
            keys: vec![AnalogKeyConfig {
                index: 2,
                key_name: "KEY_Q".into(),
                actuation_point: 0x60,
                release_point: 0x50,
                second_actuation_point: None,
                second_action: None,
            }],
        }),
        _ => Response::Ack,
    }
}

/// Sends `request` and returns the line that arrived at the other end.
fn capture_wire_line(label: &str, request: &Request) -> String {
    let socket = TestSocket::new(label);
    let listener = socket.listen();
    let daemon = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let line = read_request_line(&stream);
        reply(&stream, &Response::Ack);
        line
    });

    assert_eq!(send_to(&socket.0, request), Ok(Response::Ack));
    daemon.join().unwrap()
}

#[test]
fn send_round_trips_one_request() {
    let socket = TestSocket::new("send");
    let daemon = serve(socket.listen(), 1);

    let response = send_to(&socket.0, &Request::GetStatus).unwrap();
    assert!(matches!(response, Response::Status(status) if status.active_profile == "Live"));
    daemon.join().unwrap();
}

#[test]
fn load_snapshot_reads_live_state() {
    let socket = TestSocket::new("load");
    let daemon = serve(socket.listen(), 5);

    let snapshot = load_snapshot_from(&socket.0).unwrap();
    assert_eq!(snapshot.status.active_profile, "Live");
    assert!(!snapshot.status.unsaved_changes);
    assert_eq!(snapshot.profile.name, "Live");
    assert_eq!(snapshot.profile.lighting.brightness, 200);
    assert_eq!(snapshot.profiles.len(), 2);
    assert_eq!(snapshot.active_profile, 0);
    assert_eq!(
        snapshot.device.and_then(|device| device.serial).as_deref(),
        Some("SERIAL123")
    );
    assert_eq!(
        snapshot.macros,
        Some(vec![
            macro_without_steps("M1".into()),
            macro_without_steps("M2".into())
        ])
    );
    daemon.join().unwrap();
}

#[test]
fn load_snapshot_fails_without_a_daemon() {
    let socket = TestSocket::new("absent");
    let error = load_snapshot_from(&socket.0).unwrap_err();
    assert!(matches!(error, Error::Transport(_)), "got {error:?}");
    assert!(!error.reached_daemon());
}

#[test]
fn load_snapshot_fails_when_the_daemon_dies_midway() {
    let socket = TestSocket::new("die-midway");
    let listener = socket.listen();
    // Accepting the second connection and closing it is deterministic. Dropping the
    // listener would race with the client, whose connect can still be queued.
    let daemon = std::thread::spawn(move || {
        serve_connections(&listener, 1);
        let _ = listener.accept();
    });

    let error = load_snapshot_from(&socket.0).unwrap_err();
    assert!(matches!(error, Error::Transport(_)), "got {error:?}");
    daemon.join().unwrap();
}

#[test]
fn get_macro_returns_the_steps() {
    let socket = TestSocket::new("get-macro");
    let daemon = serve(socket.listen(), 1);

    let body = get_macro_from(&socket.0, "M1").unwrap();
    assert_eq!(body.name, "M1");
    assert_eq!(
        body.steps,
        vec![
            MacroStep::Press {
                key_name: "KEY_R".into()
            },
            MacroStep::Delay { milliseconds: 25 },
            MacroStep::Release {
                key_name: "KEY_R".into()
            },
        ]
    );
    daemon.join().unwrap();
}

#[test]
fn get_analog_state_round_trips() {
    let socket = TestSocket::new("analog");
    let daemon = serve(socket.listen(), 1);

    let analog = get_analog_state_from(&socket.0).unwrap();
    assert_eq!(
        Response::AnalogState(analog),
        canned_response(Request::GetAnalogState)
    );
    daemon.join().unwrap();

    let absent = TestSocket::new("analog-absent");
    assert_eq!(get_analog_state_from(&absent.0), None);
}

#[test]
fn a_refused_edit_is_a_response_and_not_a_transport_error() {
    let socket = TestSocket::new("refused");
    let listener = socket.listen();
    let refusal = Response::Error {
        message: "no such profile".into(),
    };
    let expected = refusal.clone();
    let daemon = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        read_request_line(&stream);
        reply(&stream, &refusal);
    });

    let request = Request::SetBrightness { level: 128 };
    assert_eq!(send_to(&socket.0, &request), Ok(expected));
    daemon.join().unwrap();

    let absent = TestSocket::new("refused-absent");
    assert!(matches!(
        send_to(&absent.0, &request),
        Err(Error::Transport(_))
    ));
}

#[test]
fn set_bind_wire_form() {
    let request = Request::SetBind {
        profile: "FPS — Default".into(),
        layer: Layer::Hypershift,
        key_name: "KEY_W".into(),
        action: Some(BindAction::Key {
            keys: vec!["KEY_F5".into()],
        }),
    };
    assert_eq!(
        capture_wire_line("set-bind", &request),
        concat!(
            r#"{"kind":"set_bind","profile":"FPS — Default","layer":"hypershift","#,
            r#""key":"KEY_W","action":{"type":"key","keys":["KEY_F5"]}}"#,
            "\n"
        )
    );
}

#[test]
fn set_actuation_wire_form() {
    let request = Request::SetActuation {
        index: 2,
        actuation_point: 0x60,
        release_point: 0x50,
        second_actuation_point: Some(0xC0),
        second_action: Some("KEY_LEFTSHIFT".into()),
    };
    assert_eq!(
        capture_wire_line("set-actuation", &request),
        concat!(
            r#"{"kind":"set_actuation","index":2,"actuation_point":96,"release_point":80,"#,
            r#""second_actuation_point":192,"second_action":"KEY_LEFTSHIFT"}"#,
            "\n"
        )
    );
}

#[test]
fn rename_wire_form() {
    let request = Request::RenameProfile {
        current_name: "FPS".into(),
        new_name: "FPSX".into(),
    };
    assert_eq!(
        capture_wire_line("rename", &request),
        "{\"kind\":\"rename_profile\",\"from\":\"FPS\",\"to\":\"FPSX\"}\n"
    );
}

#[test]
fn only_edits_leave_unsaved_changes() {
    assert!(changes_config(&Request::SetBrightness { level: 10 }));
    assert!(changes_config(&Request::CreateProfile { name: "x".into() }));
    assert!(changes_config(&Request::DeleteMacro { name: "m".into() }));
    assert!(!changes_config(&Request::SaveProfile { name: None }));
    assert!(!changes_config(&Request::SwitchProfile {
        name: "x".into()
    }));
    assert!(!changes_config(&Request::GetStatus));
}
