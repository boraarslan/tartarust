//! Requests over a real socket, handled by the daemon's own threads.

mod support;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use tartarust_daemon::ipc_server::EngineMessage;
use tartarust_daemon::state;
use tartarust_hid::fake::{Condition, FakeKeypad};
use tartarust_ipc::config::Config;
use tartarust_ipc::{BindAction, Effect, Layer, LightingState, Request, Response};
use tartarust_protocol::{device, lighting};

use support::{TestDaemon, wait_until};

fn start(test_name: &str) -> TestDaemon {
    let keypad = FakeKeypad::new(Duration::ZERO);
    let daemon = TestDaemon::start(test_name, Config::default_single(), keypad);
    wait_until("the device report", || {
        daemon.client.status().device_connected
    });
    daemon
}

fn disable_key(key_name: &str) -> Request {
    Request::SetBind {
        profile: "default".into(),
        layer: Layer::Base,
        key_name: key_name.into(),
        action: Some(BindAction::Disable),
    }
}

/// Opening a named pipe for writing blocks until someone reads it, like a disk that does
/// not answer. A save writes to this path first.
fn block_saves(config_path: &Path) {
    let status = Command::new("mkfifo")
        .arg(config_path.with_extension("toml.tmp"))
        .status()
        .expect("mkfifo");
    assert!(status.success());
}

#[test]
fn requests_are_answered() {
    let daemon = start("requests");

    assert_eq!(daemon.client.request(&Request::Ping), Response::Pong);
    let Response::Profiles(listing) = daemon.client.request(&Request::ListProfiles) else {
        panic!("expected the profiles");
    };
    assert_eq!(listing.active, "default");
    assert_eq!(listing.profiles.len(), 1);

    let Response::DeviceInfo(device_info) = daemon.client.request(&Request::GetDeviceInfo) else {
        panic!("expected the device");
    };
    assert_eq!(device_info.firmware.as_deref(), Some("v1.02"));

    daemon.key_delay(evdev::KeyCode::KEY_X);
    let Response::KeyDelays(delays) = daemon.client.request(&Request::GetKeyDelays) else {
        panic!("expected the key delays");
    };
    assert_eq!(delays.measured_keys, 2, "a press and a release");
}

#[test]
fn malformed_and_oversized_requests_are_refused() {
    let daemon = start("refusals");

    let refusal = daemon.client.send_line("{ this is not json");
    assert!(refusal.contains("malformed request"), "got {refusal}");

    let mut stream = UnixStream::connect(&daemon.client.socket).expect("connect");
    // The server may close the connection before it has read everything.
    let _ = stream.write_all(&vec![b'x'; 256 * 1024]);
    let mut refusal = String::new();
    let _ = stream.read_to_string(&mut refusal);
    assert!(refusal.contains("exceeds"), "got {refusal}");

    assert_eq!(daemon.client.request(&Request::Ping), Response::Pong);
}

#[test]
fn shutdown_is_answered_before_the_daemon_ends() {
    let mut daemon = start("shutdown");
    assert!(daemon.quit_receiver.try_recv().is_err());

    assert_eq!(daemon.client.request(&Request::Shutdown), Response::Ack);
    assert_eq!(daemon.quit_receiver.blocking_recv(), Some(()));
}

#[test]
fn a_save_is_on_disk_when_it_is_answered() {
    let daemon = start("save");
    daemon.client.request(&disable_key("KEY_A"));
    assert!(daemon.client.status().unsaved_changes);

    assert_eq!(
        daemon.client.request(&Request::SaveProfile { name: None }),
        Response::Ack
    );
    let saved = state::load(&daemon.config_path()).expect("saved config");
    assert_eq!(saved.profiles["default"].base["KEY_A"], BindAction::Disable);
    assert!(!daemon.client.status().unsaved_changes);
}

#[test]
fn a_failed_save_says_why_and_stays_unsaved() {
    let daemon = start("failed-save");
    std::fs::create_dir(daemon.config_path()).expect("a directory where the file belongs");
    daemon.client.request(&disable_key("KEY_A"));

    let Response::Error { message } = daemon.client.request(&Request::SaveProfile { name: None })
    else {
        panic!("the save must fail");
    };
    assert!(message.contains("config.toml"), "got {message}");
    assert!(daemon.client.status().unsaved_changes);
}

#[test]
fn everything_else_goes_on_while_a_save_and_the_device_hang() {
    let daemon = start("hanging");
    block_saves(&daemon.config_path());
    daemon.keypad.set_condition(Condition::Stalled);

    let client = &daemon.client;
    std::thread::scope(|scope| {
        let save = scope.spawn(|| client.request(&Request::SaveProfile { name: None }));
        daemon.client.request(&Request::SetBrightness { level: 7 });
        assert!(daemon.client.status().unsaved_changes);
        daemon.key_delay(evdev::KeyCode::KEY_X);
        assert!(!save.is_finished());

        // Reading the pipe lets the save go on. It fails, because a pipe cannot be synced.
        let pipe = daemon.config_path().with_extension("toml.tmp");
        std::fs::read(pipe).expect("read what the save wrote");
        assert!(matches!(save.join().unwrap(), Response::Error { .. }));
    });
    daemon.keypad.set_condition(Condition::Answering);
}

#[test]
fn discard_brings_the_saved_light_back() {
    let daemon = start("discard");
    let brightness = |level: u8| device::set_brightness(level);
    wait_until("the light at start", || {
        daemon.keypad.writes() == [lighting::effect_spectrum(), brightness(255)]
    });

    daemon.client.request(&Request::SetLighting {
        profile: Some("default".into()),
        lighting: LightingState {
            effect: Effect::None,
            brightness: 7,
        },
    });
    wait_until("the edited light", || {
        daemon
            .keypad
            .writes()
            .ends_with(&[lighting::effect_none(), brightness(7)])
    });

    daemon.client.request(&Request::DiscardChanges);
    wait_until("the saved light", || {
        daemon
            .keypad
            .writes()
            .ends_with(&[lighting::effect_spectrum(), brightness(255)])
    });
}

#[test]
fn a_lost_keypad_reads_as_disconnected() {
    let daemon = start("lost");
    daemon.engine_sender.send(EngineMessage::Detached).unwrap();
    assert!(!daemon.client.status().device_connected);
}
