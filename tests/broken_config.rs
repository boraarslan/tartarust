//! The installed daemon with a config file that it cannot read.

use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use tartarust_ipc::client::Client;
use tartarust_ipc::{Edit, KeypadPresence, Refusal, Request, ServerMessage, Settings};

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn connect(socket: &Path) -> Client {
    let started_at = Instant::now();
    loop {
        match Client::connect(socket) {
            Ok(client) => return client,
            Err(error) if started_at.elapsed() > Duration::from_secs(10) => panic!("{error}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

#[test]
fn the_daemon_says_what_is_wrong_and_leaves_the_file_alone() {
    let name = format!("tartarust-broken-config-{}", std::process::id());
    let directory = std::env::temp_dir().join(name);
    std::fs::create_dir(&directory).unwrap();
    let (config, socket) = (directory.join("config.toml"), directory.join("socket"));
    let text = "version = 2\n\n[tartarus\n";
    std::fs::write(&config, text).unwrap();

    let daemon = Command::new(env!("CARGO_BIN_EXE_tartarust-daemon"))
        .args(["run", "--config"])
        .arg(&config)
        .env("TARTARUST_SOCKET", &socket)
        // No tray icon on the desktop of whoever runs the tests.
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .spawn()
        .unwrap();
    let daemon = Daemon(daemon);
    let mut client = connect(&socket);

    let messages = client.request(&Request::Subscribe).unwrap().unwrap();
    let [ServerMessage::State(state)] = &messages[..] else {
        panic!("expected the state, got {messages:?}");
    };
    assert!(matches!(
        state.settings,
        Settings::Invalid { line: Some(3), .. }
    ));
    assert_eq!(state.keypad.presence, KeypadPresence::Absent);

    let requests = [
        Request::Edit(Edit::SetAutoSwitch { enabled: false }),
        Request::SelectProfile {
            device: tartarust_ipc::RemappedDevice::Tartarus,
            profile: "default".into(),
        },
        Request::Save,
        Request::Discard,
    ];
    for request in requests {
        assert_eq!(
            client.request(&request).unwrap(),
            Err(Refusal::SettingsInvalid),
            "{request:?}"
        );
    }
    drop(daemon);
    assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
    std::fs::remove_dir_all(&directory).unwrap();
}
