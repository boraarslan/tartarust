//! The sink is a real uinput device, so it must be grabbed before the first
//! injection or remapped events reach the focused window. Tests print `SKIPPED`
//! and pass without a writable `/dev/uinput`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, Device, EventType, KeyCode, KeyEvent};

use tartarust_daemon::engine::Engine;
use tartarust_daemon::ipc_server::EngineMessage;
use tartarust_daemon::state::{AnalogConfig, Config, InputMode};
use tartarust_daemon::{input, output, pipeline};

use tartarust_ipc::model::{BindAction, Macro, MacroStep, Profile};

const DAEMON_VERSION: &str = "test";

fn uinput_available() -> bool {
    let mut keys = AttributeSet::<KeyCode>::new();
    keys.insert(KeyCode::KEY_A);
    VirtualDevice::builder()
        .and_then(|builder| builder.name("tartarust-uinput-probe").with_keys(&keys))
        .and_then(|builder| builder.build())
        .is_ok()
}

/// Keys below 0x100 are what make the daemon treat the node as a keyboard.
fn build_source() -> VirtualDevice {
    let mut keys = AttributeSet::<KeyCode>::new();
    for key_code in [
        KeyCode::KEY_A,
        KeyCode::KEY_B,
        KeyCode::KEY_LEFTALT,
        KeyCode::KEY_F1,
        KeyCode::KEY_H,
        KeyCode::KEY_I,
        KeyCode::KEY_1,
        KeyCode::KEY_2,
        KeyCode::KEY_3,
        KeyCode::KEY_4,
        KeyCode::KEY_5,
        KeyCode::KEY_6,
        KeyCode::KEY_7,
        KeyCode::KEY_8,
    ] {
        keys.insert(key_code);
    }
    VirtualDevice::builder()
        .unwrap()
        .name("tartarust-test-source")
        .with_keys(&keys)
        .unwrap()
        .build()
        .unwrap()
}

fn node_path(device: &mut VirtualDevice) -> PathBuf {
    for _ in 0..100 {
        if let Ok(nodes) = device.enumerate_dev_nodes_blocking()
            && let Some(event_node) = nodes.flatten().next()
        {
            return event_node;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("source device event node never appeared in sysfs");
}

/// A new uinput node is `root:root 0600` until udev applies the `input` group.
fn open_with_retry(path: &std::path::Path) -> Device {
    for _ in 0..200 {
        match Device::open(path) {
            Ok(device) => return device,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("opening {}: {error}", path.display()),
        }
    }
    panic!(
        "{} stayed permission-denied (udev never applied input group)",
        path.display()
    );
}

fn tap_key(source: &mut VirtualDevice, code: KeyCode) {
    source.emit(&[*KeyEvent::new(code, 1)]).unwrap();
    source.emit(&[*KeyEvent::new(code, 0)]).unwrap();
}

fn read_keys(sink: &mut Device, expected_count: usize, timeout: Duration) -> Vec<(u16, i32)> {
    let mut collected = Vec::new();
    let deadline = Instant::now() + timeout;
    while collected.len() < expected_count && Instant::now() < deadline {
        match sink.fetch_events() {
            Ok(events) => {
                for event in events {
                    if event.event_type() == EventType::KEY {
                        collected.push((event.code(), event.value()));
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => break,
        }
    }
    collected
}

fn test_config() -> Config {
    let mut profile = Profile::new("default");
    profile.base.insert(
        "KEY_A".into(),
        BindAction::Key {
            keys: vec!["KEY_B".into()],
        },
    );
    profile
        .base
        .insert("KEY_LEFTALT".into(), BindAction::Hypershift);
    profile
        .base
        .insert("KEY_B".into(), BindAction::Macro { name: "hi".into() });
    profile.hypershift.insert(
        "KEY_A".into(),
        BindAction::Key {
            keys: vec!["KEY_F1".into()],
        },
    );

    let mut profiles = std::collections::BTreeMap::new();
    profiles.insert("default".into(), profile);
    let mut macros = std::collections::BTreeMap::new();
    macros.insert(
        "hi".into(),
        Macro {
            name: "hi".into(),
            steps: vec![
                MacroStep::Press {
                    key_name: "KEY_H".into(),
                },
                MacroStep::Release {
                    key_name: "KEY_H".into(),
                },
                MacroStep::Press {
                    key_name: "KEY_I".into(),
                },
                MacroStep::Release {
                    key_name: "KEY_I".into(),
                },
            ],
        },
    );
    Config {
        default_profile: "default".into(),
        auto_switch: false,
        tray: true,
        input_mode: InputMode::Digital,
        analog: AnalogConfig::default(),
        profiles,
        macros,
    }
}

fn passthrough_config() -> Config {
    let profile = Profile::new("default");
    let mut profiles = std::collections::BTreeMap::new();
    profiles.insert("default".into(), profile);
    Config {
        default_profile: "default".into(),
        auto_switch: false,
        tray: true,
        input_mode: InputMode::Digital,
        analog: AnalogConfig::default(),
        profiles,
        macros: std::collections::BTreeMap::new(),
    }
}

#[test]
fn synthetic_loopback_remaps_keys_hypershift_and_macros() {
    if !uinput_available() {
        eprintln!("SKIPPED synthetic_loopback: /dev/uinput not writable here");
        return;
    }
    eprintln!("RAN synthetic_loopback: /dev/uinput available");

    let mut source = build_source();
    let source_path = node_path(&mut source);

    let output_handle = output::spawn().expect("output sink");
    let output_sender = output_handle.sender();
    let sink_path = output_handle
        .node_paths()
        .first()
        .cloned()
        .expect("sink node never appeared in sysfs (output::spawn's 500ms retry elapsed)");
    // Dropping the handle would hang a failing test: it joins the output thread, which
    // runs as long as the engine thread holds a sender.
    std::mem::forget(output_handle);

    let mut sink_reader = open_with_retry(&sink_path);
    sink_reader.grab().expect("grab sink");
    sink_reader
        .set_nonblocking(true)
        .expect("set sink non-blocking");

    drop(open_with_retry(&source_path));
    let mut node = input::open_node(&source_path).expect("open source node");
    input::grab_unchecked(&mut node).expect("grab source");

    let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();
    let device = tartarust_daemon::device::spawn();
    let _reader =
        pipeline::spawn_reader(node, engine_sender, Arc::new(RwLock::new(HashSet::new())));
    let engine = Engine::new(test_config());
    let _engine = pipeline::spawn_engine(
        engine,
        engine_receiver,
        output_sender,
        device,
        std::env::temp_dir().join("tartarust-loopback-nonexistent.toml"),
        DAEMON_VERSION,
        tokio::sync::mpsc::unbounded_channel::<()>().0,
    );

    std::thread::sleep(Duration::from_millis(150));

    tap_key(&mut source, KeyCode::KEY_A);
    let received = read_keys(&mut sink_reader, 2, Duration::from_secs(2));
    assert_eq!(
        received,
        vec![(KeyCode::KEY_B.0, 1), (KeyCode::KEY_B.0, 0)],
        "KEY_A should remap to KEY_B"
    );

    source
        .emit(&[*KeyEvent::new(KeyCode::KEY_LEFTALT, 1)])
        .unwrap();
    std::thread::sleep(Duration::from_millis(30));
    tap_key(&mut source, KeyCode::KEY_A);
    let received = read_keys(&mut sink_reader, 2, Duration::from_secs(2));
    assert_eq!(
        received,
        vec![(KeyCode::KEY_F1.0, 1), (KeyCode::KEY_F1.0, 0)],
        "with Hypershift held, KEY_A should remap to KEY_F1"
    );
    source
        .emit(&[*KeyEvent::new(KeyCode::KEY_LEFTALT, 0)])
        .unwrap();
    std::thread::sleep(Duration::from_millis(30));

    tap_key(&mut source, KeyCode::KEY_B);
    let received = read_keys(&mut sink_reader, 4, Duration::from_secs(3));
    assert_eq!(
        received,
        vec![
            (KeyCode::KEY_H.0, 1),
            (KeyCode::KEY_H.0, 0),
            (KeyCode::KEY_I.0, 1),
            (KeyCode::KEY_I.0, 0),
        ],
        "KEY_B should play the hi macro (H, I)"
    );

    drop(sink_reader);
    std::mem::forget(source);
}

/// Uses `EVIOCREVOKE` because destroying the source would make the kernel send the
/// key-up itself, hiding a missing `ReleaseAll`.
#[test]
fn revoke_mid_hold_releases_held_keys() {
    use std::os::fd::{AsRawFd, BorrowedFd};

    if !uinput_available() {
        eprintln!("SKIPPED revoke_mid_hold: /dev/uinput not writable here");
        return;
    }
    eprintln!("RAN revoke_mid_hold: /dev/uinput available");

    let mut source = build_source();
    let source_path = node_path(&mut source);

    let output_handle = output::spawn().expect("output sink");
    let output_sender = output_handle.sender();
    let sink_path = output_handle
        .node_paths()
        .first()
        .cloned()
        .expect("sink node never appeared in sysfs (output::spawn's 500ms retry elapsed)");
    std::mem::forget(output_handle);

    let mut sink_reader = open_with_retry(&sink_path);
    sink_reader.grab().expect("grab sink");
    sink_reader.set_nonblocking(true).expect("nonblocking");

    drop(open_with_retry(&source_path));
    let mut node = input::open_node(&source_path).expect("open source node");
    input::grab_unchecked(&mut node).expect("grab source");

    // The duplicate shares the reader's evdev client, so revoking it revokes the reader.
    let duplicate_descriptor = unsafe { BorrowedFd::borrow_raw(node.device.as_raw_fd()) }
        .try_clone_to_owned()
        .expect("dup source fd");

    let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();
    let device = tartarust_daemon::device::spawn();
    let _reader =
        pipeline::spawn_reader(node, engine_sender, Arc::new(RwLock::new(HashSet::new())));
    let engine = Engine::new(test_config());
    let _engine = pipeline::spawn_engine(
        engine,
        engine_receiver,
        output_sender,
        device,
        std::env::temp_dir().join("tartarust-loopback-nonexistent.toml"),
        DAEMON_VERSION,
        tokio::sync::mpsc::unbounded_channel::<()>().0,
    );

    std::thread::sleep(Duration::from_millis(150));

    source.emit(&[*KeyEvent::new(KeyCode::KEY_A, 1)]).unwrap();
    let presses = read_keys(&mut sink_reader, 1, Duration::from_secs(2));
    assert_eq!(
        presses,
        vec![(KeyCode::KEY_B.0, 1)],
        "held KEY_A -> KEY_B down"
    );

    // _IOW('E', 0x91, int)
    const EVIOCREVOKE: std::os::raw::c_ulong = 0x4004_4591;
    unsafe extern "C" {
        fn ioctl(
            file_descriptor: std::os::raw::c_int,
            request: std::os::raw::c_ulong,
            ...
        ) -> std::os::raw::c_int;
    }
    // The kernel rejects any non-null argument to EVIOCREVOKE with EINVAL.
    let ioctl_status = unsafe {
        ioctl(
            duplicate_descriptor.as_raw_fd(),
            EVIOCREVOKE,
            std::ptr::null::<std::os::raw::c_int>(),
        )
    };
    assert_eq!(ioctl_status, 0, "EVIOCREVOKE failed on the dup'd source fd");
    drop(duplicate_descriptor);

    // Revoking also dropped the reader's grab, so grab again before the key-up or it
    // reaches the focused window.
    let mut regrabbed_source = open_with_retry(&source_path);
    regrabbed_source
        .grab()
        .expect("re-grab source after revoke");
    source.emit(&[*KeyEvent::new(KeyCode::KEY_A, 0)]).unwrap();

    let releases = read_keys(&mut sink_reader, 1, Duration::from_secs(3));
    assert_eq!(
        releases,
        vec![(KeyCode::KEY_B.0, 0)],
        "revoke mid-hold must release the held KEY_B (no stuck key)"
    );

    drop(sink_reader);
    drop(regrabbed_source);
    std::mem::forget(source);
}

#[test]
fn nkro_eight_simultaneous_keys_pass_through() {
    if !uinput_available() {
        eprintln!("SKIPPED nkro_eight_simultaneous: /dev/uinput not writable here");
        return;
    }
    eprintln!("RAN nkro_eight_simultaneous: /dev/uinput available");

    const NUMBER_KEYS: [KeyCode; 8] = [
        KeyCode::KEY_1,
        KeyCode::KEY_2,
        KeyCode::KEY_3,
        KeyCode::KEY_4,
        KeyCode::KEY_5,
        KeyCode::KEY_6,
        KeyCode::KEY_7,
        KeyCode::KEY_8,
    ];

    let mut source = build_source();
    let source_path = node_path(&mut source);

    let output_handle = output::spawn().expect("output sink");
    let output_sender = output_handle.sender();
    let sink_path = output_handle
        .node_paths()
        .first()
        .cloned()
        .expect("sink node never appeared in sysfs (output::spawn's 500ms retry elapsed)");
    std::mem::forget(output_handle);

    let mut sink_reader = open_with_retry(&sink_path);
    sink_reader.grab().expect("grab sink");
    sink_reader
        .set_nonblocking(true)
        .expect("set sink non-blocking");

    drop(open_with_retry(&source_path));
    let mut node = input::open_node(&source_path).expect("open source node");
    input::grab_unchecked(&mut node).expect("grab source");

    let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();
    let device = tartarust_daemon::device::spawn();
    let _reader =
        pipeline::spawn_reader(node, engine_sender, Arc::new(RwLock::new(HashSet::new())));
    let engine = Engine::new(passthrough_config());
    let _engine = pipeline::spawn_engine(
        engine,
        engine_receiver,
        output_sender,
        device,
        std::env::temp_dir().join("tartarust-loopback-nonexistent.toml"),
        DAEMON_VERSION,
        tokio::sync::mpsc::unbounded_channel::<()>().0,
    );

    std::thread::sleep(Duration::from_millis(150));

    for key_code in NUMBER_KEYS {
        source.emit(&[*KeyEvent::new(key_code, 1)]).unwrap();
    }
    let presses = read_keys(&mut sink_reader, 8, Duration::from_secs(3));
    assert_eq!(
        presses.len(),
        8,
        "expected 8 concurrent key-downs on the sink (NKRO), got {presses:?}"
    );
    for key_code in NUMBER_KEYS {
        assert!(
            presses.contains(&(key_code.0, 1)),
            "key {key_code:?} down missing from sink (rollover cap?); got {presses:?}"
        );
    }

    for key_code in NUMBER_KEYS {
        source.emit(&[*KeyEvent::new(key_code, 0)]).unwrap();
    }
    let releases = read_keys(&mut sink_reader, 8, Duration::from_secs(3));
    assert_eq!(
        releases.len(),
        8,
        "expected 8 key-ups on the sink (no stuck keys), got {releases:?}"
    );
    for key_code in NUMBER_KEYS {
        assert!(
            releases.contains(&(key_code.0, 0)),
            "key {key_code:?} up missing from sink (stuck key); got {releases:?}"
        );
    }

    drop(sink_reader);
    std::mem::forget(source);
}

#[test]
fn drop_set_filters_claimed_key_but_passes_unclaimed() {
    if !uinput_available() {
        eprintln!("SKIPPED drop_set_filters: /dev/uinput not writable here");
        return;
    }
    eprintln!("RAN drop_set_filters: /dev/uinput available");

    let mut source = build_source();
    let source_path = node_path(&mut source);

    let output_handle = output::spawn().expect("output sink");
    let output_sender = output_handle.sender();
    let sink_path = output_handle
        .node_paths()
        .first()
        .cloned()
        .expect("sink node never appeared in sysfs (output::spawn's 500ms retry elapsed)");
    std::mem::forget(output_handle);

    let mut sink_reader = open_with_retry(&sink_path);
    sink_reader.grab().expect("grab sink");
    sink_reader
        .set_nonblocking(true)
        .expect("set sink non-blocking");

    drop(open_with_retry(&source_path));
    let mut node = input::open_node(&source_path).expect("open source node");
    input::grab_unchecked(&mut node).expect("grab source");

    // KEY_A remaps to KEY_B and KEY_B plays the `hi` macro.
    let drop_keys: tartarust_daemon::analog_source::ClaimedKeys =
        Arc::new(RwLock::new(HashSet::from([KeyCode::KEY_A.0])));
    let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();
    let device = tartarust_daemon::device::spawn();
    let _reader = pipeline::spawn_reader(node, engine_sender, drop_keys.clone());
    let engine = Engine::new(test_config());
    let _engine = pipeline::spawn_engine(
        engine,
        engine_receiver,
        output_sender,
        device,
        std::env::temp_dir().join("tartarust-loopback-nonexistent.toml"),
        DAEMON_VERSION,
        tokio::sync::mpsc::unbounded_channel::<()>().0,
    );

    std::thread::sleep(Duration::from_millis(150));

    tap_key(&mut source, KeyCode::KEY_A);
    let received = read_keys(&mut sink_reader, 1, Duration::from_millis(700));
    assert!(
        received.is_empty(),
        "claimed KEY_A must be dropped before the engine (no raw key, no remap); got {received:?}"
    );

    tap_key(&mut source, KeyCode::KEY_B);
    let received = read_keys(&mut sink_reader, 4, Duration::from_secs(3));
    assert_eq!(
        received,
        vec![
            (KeyCode::KEY_H.0, 1),
            (KeyCode::KEY_H.0, 0),
            (KeyCode::KEY_I.0, 1),
            (KeyCode::KEY_I.0, 0),
        ],
        "unclaimed KEY_B must still remap through the filtered reader"
    );

    drop_keys.write().unwrap().clear();
    tap_key(&mut source, KeyCode::KEY_A);
    let received = read_keys(&mut sink_reader, 2, Duration::from_secs(2));
    assert_eq!(
        received,
        vec![(KeyCode::KEY_B.0, 1), (KeyCode::KEY_B.0, 0)],
        "un-claimed KEY_A must start flowing (and remapping) again"
    );

    source.emit(&[*KeyEvent::new(KeyCode::KEY_A, 1)]).unwrap();
    let received = read_keys(&mut sink_reader, 1, Duration::from_secs(2));
    assert_eq!(
        received,
        vec![(KeyCode::KEY_B.0, 1)],
        "held KEY_A -> KEY_B down"
    );
    drop_keys.write().unwrap().insert(KeyCode::KEY_A.0);
    source.emit(&[*KeyEvent::new(KeyCode::KEY_A, 0)]).unwrap();
    let received = read_keys(&mut sink_reader, 1, Duration::from_secs(2));
    assert_eq!(
        received,
        vec![(KeyCode::KEY_B.0, 0)],
        "an UP must follow its press's forward decision even if the key was \
         claimed mid-hold (no stuck key)"
    );

    source.emit(&[*KeyEvent::new(KeyCode::KEY_A, 1)]).unwrap();
    // A dropped event has no output to wait for; this later tap arriving proves the
    // reader has already decided on the KEY_A down.
    tap_key(&mut source, KeyCode::KEY_H);
    let received = read_keys(&mut sink_reader, 2, Duration::from_secs(2));
    assert_eq!(
        received,
        vec![(KeyCode::KEY_H.0, 1), (KeyCode::KEY_H.0, 0)],
        "sentinel tap must pass through (sync point for the dropped down)"
    );
    drop_keys.write().unwrap().clear();
    source.emit(&[*KeyEvent::new(KeyCode::KEY_A, 0)]).unwrap();
    let received = read_keys(&mut sink_reader, 1, Duration::from_millis(700));
    assert!(
        received.is_empty(),
        "the UP of a dropped press must also be dropped after a mid-hold \
         un-claim; got {received:?}"
    );

    drop(sink_reader);
    std::mem::forget(source);
}

#[test]
fn thumb_alt_base_remap_in_four_way_mode() {
    if !uinput_available() {
        eprintln!("SKIPPED thumb_alt_base_remap: /dev/uinput not writable here");
        return;
    }
    eprintln!("RAN thumb_alt_base_remap: /dev/uinput available");

    let mut profile = Profile::new("Default");
    profile.thumb_axis_mode = tartarust_ipc::model::ThumbAxisMode::Four;
    profile.base.insert(
        "KEY_LEFTALT".into(),
        BindAction::Key {
            keys: vec!["KEY_ESC".into()],
        },
    );
    let mut profiles = std::collections::BTreeMap::new();
    profiles.insert("Default".into(), profile);
    let config = Config {
        default_profile: "Default".into(),
        auto_switch: false,
        tray: true,
        input_mode: InputMode::Digital,
        analog: AnalogConfig::default(),
        profiles,
        macros: std::collections::BTreeMap::new(),
    };

    let mut source = build_source();
    let source_path = node_path(&mut source);
    let output_handle = output::spawn().expect("output sink");
    let output_sender = output_handle.sender();
    let sink_path = output_handle
        .node_paths()
        .first()
        .cloned()
        .expect("sink node never appeared in sysfs (output::spawn's 500ms retry elapsed)");
    std::mem::forget(output_handle);

    let mut sink_reader = open_with_retry(&sink_path);
    sink_reader.grab().expect("grab sink");
    sink_reader
        .set_nonblocking(true)
        .expect("set sink non-blocking");

    drop(open_with_retry(&source_path));
    let mut node = input::open_node(&source_path).expect("open source node");
    input::grab_unchecked(&mut node).expect("grab source");

    let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();
    let device = tartarust_daemon::device::spawn();
    let _reader =
        pipeline::spawn_reader(node, engine_sender, Arc::new(RwLock::new(HashSet::new())));
    let engine = Engine::new(config);
    let _engine = pipeline::spawn_engine(
        engine,
        engine_receiver,
        output_sender,
        device,
        std::env::temp_dir().join("tartarust-loopback-nonexistent.toml"),
        DAEMON_VERSION,
        tokio::sync::mpsc::unbounded_channel::<()>().0,
    );
    std::thread::sleep(Duration::from_millis(150));

    tap_key(&mut source, KeyCode::KEY_LEFTALT);
    let received = read_keys(&mut sink_reader, 2, Duration::from_secs(2));
    assert_eq!(
        received,
        vec![(KeyCode::KEY_ESC.0, 1), (KeyCode::KEY_ESC.0, 0)],
        "first thumb-button tap must emit ESC down/up"
    );

    tap_key(&mut source, KeyCode::KEY_LEFTALT);
    let received = read_keys(&mut sink_reader, 2, Duration::from_secs(2));
    assert_eq!(
        received,
        vec![(KeyCode::KEY_ESC.0, 1), (KeyCode::KEY_ESC.0, 0)],
        "second thumb-button tap must emit ESC down/up (held-state must clear)"
    );

    drop(sink_reader);
    std::mem::forget(source);
}

/// Firmware v1.02 sends the grid on the NKRO node and the thumb cluster on the boot node.
#[test]
fn two_source_nodes_feed_one_engine() {
    if !uinput_available() {
        eprintln!("SKIPPED two_source_nodes: /dev/uinput not writable here");
        return;
    }
    eprintln!("RAN two_source_nodes: /dev/uinput available");

    let mut profile = Profile::new("default");
    profile.base.insert(
        "KEY_A".into(),
        BindAction::Key {
            keys: vec!["KEY_B".into()],
        },
    );
    profile.base.insert(
        "KEY_LEFTALT".into(),
        BindAction::Key {
            keys: vec!["KEY_ESC".into()],
        },
    );
    let mut profiles = std::collections::BTreeMap::new();
    profiles.insert("default".into(), profile);
    let config = Config {
        default_profile: "default".into(),
        auto_switch: false,
        tray: true,
        input_mode: InputMode::Digital,
        analog: AnalogConfig::default(),
        profiles,
        macros: std::collections::BTreeMap::new(),
    };

    let mut grid_source = build_source();
    let grid_path = node_path(&mut grid_source);
    let mut thumb_source = build_source();
    let thumb_path = node_path(&mut thumb_source);

    let output_handle = output::spawn().expect("output sink");
    let output_sender = output_handle.sender();
    let sink_path = output_handle
        .node_paths()
        .first()
        .cloned()
        .expect("sink node never appeared in sysfs (output::spawn's 500ms retry elapsed)");
    std::mem::forget(output_handle);

    let mut sink_reader = open_with_retry(&sink_path);
    sink_reader.grab().expect("grab sink");
    sink_reader
        .set_nonblocking(true)
        .expect("set sink non-blocking");

    let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();
    let no_claimed_keys: Arc<RwLock<HashSet<u16>>> = Arc::new(RwLock::new(HashSet::new()));
    for path in [&grid_path, &thumb_path] {
        drop(open_with_retry(path));
        let mut node = input::open_node(path).expect("open source node");
        input::grab_unchecked(&mut node).expect("grab source");
        pipeline::spawn_reader(node, engine_sender.clone(), no_claimed_keys.clone());
    }
    let device = tartarust_daemon::device::spawn();
    let engine = Engine::new(config);
    let _engine = pipeline::spawn_engine(
        engine,
        engine_receiver,
        output_sender,
        device,
        std::env::temp_dir().join("tartarust-loopback-nonexistent.toml"),
        DAEMON_VERSION,
        tokio::sync::mpsc::unbounded_channel::<()>().0,
    );
    std::thread::sleep(Duration::from_millis(150));

    tap_key(&mut grid_source, KeyCode::KEY_A);
    let received = read_keys(&mut sink_reader, 2, Duration::from_secs(2));
    assert_eq!(
        received,
        vec![(KeyCode::KEY_B.0, 1), (KeyCode::KEY_B.0, 0)],
        "grid-node KEY_A must remap to KEY_B"
    );

    tap_key(&mut thumb_source, KeyCode::KEY_LEFTALT);
    let received = read_keys(&mut sink_reader, 2, Duration::from_secs(2));
    assert_eq!(
        received,
        vec![(KeyCode::KEY_ESC.0, 1), (KeyCode::KEY_ESC.0, 0)],
        "thumb-node KEY_LEFTALT must remap to KEY_ESC"
    );

    drop(sink_reader);
    std::mem::forget(grid_source);
    std::mem::forget(thumb_source);
}
