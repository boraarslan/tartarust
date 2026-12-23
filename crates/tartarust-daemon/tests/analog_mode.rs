//! The keypad in analog mode: its two keyboard nodes, its pressure reports and its control node,
//! read and written by the daemon's own threads. Needs a writable `/dev/uinput`.

mod support;

use std::time::{Duration, Instant};

use evdev::KeyCode;
use evdev::uinput::VirtualDevice;

use tartarust_daemon::input::NKRO_INTERFACE;
use tartarust_daemon::state::Config;
use tartarust_hid::AnalogReader;
use tartarust_hid::fake::FakePressure;
use tartarust_protocol::device::DeviceMode;

use support::{
    Loopback, build_keyboard, node_path, press, release, source_node, tap, uinput_available,
    wait_until,
};

const BOOT_INTERFACE: u8 = 0;
const PRESSED: u8 = 0xFF;

/// Index 0 of the pressure report is KEY_1 and index 1 is KEY_2.
struct AnalogKeypad {
    loopback: Loopback,
    grid: VirtualDevice,
    thumb: VirtualDevice,
}

impl AnalogKeypad {
    fn attach(reader: AnalogReader) -> Self {
        let loopback = Loopback::start(Config::default_single());
        let mut grid = build_keyboard("tartarust-test-grid");
        let mut thumb = build_keyboard("tartarust-test-thumb");
        let nodes = vec![
            source_node(&node_path(&mut grid), Some(NKRO_INTERFACE)),
            source_node(&node_path(&mut thumb), Some(BOOT_INTERFACE)),
        ];
        loopback.attach(nodes, Some(reader));

        wait_until("DRIVER mode", || {
            loopback.keypad.mode() == DeviceMode::Driver
        });
        AnalogKeypad {
            loopback,
            grid,
            thumb,
        }
    }
}

#[test]
fn pressure_and_thumb_keys_work_side_by_side() {
    if !uinput_available() {
        return;
    }
    let (mut pressure, reader) = FakePressure::pair();
    let mut keypad = AnalogKeypad::attach(reader);

    pressure.send(0, PRESSED);
    keypad.loopback.expect_keys(&[(KeyCode::KEY_1, 1)], "grid");
    tap(&mut keypad.thumb, KeyCode::KEY_LEFTALT);
    keypad.loopback.expect_keys(
        &[(KeyCode::KEY_LEFTALT, 1), (KeyCode::KEY_LEFTALT, 0)],
        "thumb button",
    );
    pressure.send(0, 0);
    keypad.loopback.expect_keys(&[(KeyCode::KEY_1, 0)], "grid");
}

#[test]
fn a_lost_driver_mode_is_repaired_by_the_next_grid_key() {
    if !uinput_available() {
        return;
    }
    let (mut pressure, reader) = FakePressure::pair();
    let mut keypad = AnalogKeypad::attach(reader);
    pressure.send(0, PRESSED);
    keypad.loopback.expect_keys(&[(KeyCode::KEY_1, 1)], "grid");

    keypad.loopback.keypad.set_mode(DeviceMode::Normal);
    tap(&mut keypad.grid, KeyCode::KEY_2);
    keypad.loopback.expect_keys(
        &[(KeyCode::KEY_1, 0)],
        "the held key goes up, and the normal key types nothing",
    );
    wait_until("the repair", || {
        keypad.loopback.keypad.mode() == DeviceMode::Driver
    });

    pressure.send(1, PRESSED);
    pressure.send(1, 0);
    keypad.loopback.expect_keys(
        &[(KeyCode::KEY_2, 1), (KeyCode::KEY_2, 0)],
        "pressure works again",
    );
}

/// The kernel drops the newest reports when 63 wait, so the last release may be missing.
#[test]
fn a_key_does_not_stay_down_after_a_full_report_queue() {
    if !uinput_available() {
        return;
    }
    let (mut pressure, reader) = FakePressure::pair();
    for _ in 0..63 {
        pressure.send(0, PRESSED);
    }
    let mut keypad = AnalogKeypad::attach(reader);
    keypad.loopback.expect_keys(
        &[(KeyCode::KEY_1, 1), (KeyCode::KEY_1, 0)],
        "released without a report",
    );
}

#[test]
fn an_unplug_releases_the_keys_and_reads_as_disconnected() {
    if !uinput_available() {
        return;
    }
    let (mut pressure, reader) = FakePressure::pair();
    let mut keypad = AnalogKeypad::attach(reader);
    pressure.send(0, PRESSED);
    keypad.loopback.expect_keys(&[(KeyCode::KEY_1, 1)], "grid");

    drop(pressure);
    keypad
        .loopback
        .expect_keys(&[(KeyCode::KEY_1, 0)], "the lost keypad releases its key");
    wait_until("NORMAL mode", || {
        keypad.loopback.keypad.mode() == DeviceMode::Normal
    });
}

/// The desktop has seen the press, so it has to see the release as well.
#[test]
fn a_key_held_at_the_start_does_not_stay_down_on_the_desktop() {
    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(Config::default_single());
    let mut keyboard = build_keyboard("tartarust-test-source");
    let path = node_path(&mut keyboard);
    let node = source_node(&path, None);
    let mut desktop = evdev::Device::open(&path).expect("open the source as the desktop does");
    desktop.set_nonblocking(true).expect("non-blocking source");
    press(&mut keyboard, KeyCode::KEY_F1);
    loopback.attach(vec![node], None);

    release(&mut keyboard, KeyCode::KEY_F1);
    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while seen.len() < 2 && Instant::now() < deadline {
        let Ok(events) = desktop.fetch_events() else {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        };
        seen.extend(
            events
                .filter(|event| event.code() == KeyCode::KEY_F1.0)
                .map(|event| event.value()),
        );
    }
    assert_eq!(seen, [1, 0], "the desktop sees the press and the release");

    // The grab follows the release, and nothing tells when.
    let is_taken_over = (0..50).any(|_| {
        tap(&mut keyboard, KeyCode::KEY_F1);
        let keys = loopback.read_keys(2, Duration::from_millis(40));
        keys == [(KeyCode::KEY_F1, 1), (KeyCode::KEY_F1, 0)]
    });
    assert!(is_taken_over, "the keypad is taken over after the release");
}
