//! Keys travel from one uinput device through the input thread and the engine to another.
//! Needs a writable `/dev/uinput`.

mod support;

use std::io::Write;
use std::os::unix::net::UnixStream;

use evdev::KeyCode;

use tartarust_daemon::input;
use tartarust_daemon::mouse_link::{LinkParts, MouseLinkThread};
use tartarust_hid::fake::FakeMouseLink;
use tartarust_hid::{MouseControl, Transport};
use tartarust_ipc::config::Config;
use tartarust_ipc::model::{BindAction, Macro, MacroStep, Profile, ThumbAxisMode};
use tartarust_ipc::{ControlId, MouseLink, RemappedDevice};

use support::{
    Loopback, build_keyboard, node_path, open_with_retry, press, release, source_node, tap,
    uinput_available, wait_until,
};

fn key(name: &str) -> BindAction {
    BindAction::Key {
        keys: vec![name.parse().unwrap()],
    }
}

/// The control that types the key of this name by itself.
fn control(key_name: &str) -> ControlId {
    ControlId::all_of(RemappedDevice::Tartarus)
        .find(|control| control.factory_key() == Some(key_name))
        .expect("a key of the keypad")
}

fn config_with(edit: impl FnOnce(&mut Profile)) -> Config {
    let mut config = Config::default_single();
    edit(
        config
            .tartarus
            .profiles
            .get_mut("default")
            .expect("default profile"),
    );
    config
}

/// KEY_A types B, and F1 with Hypershift. KEY_LEFTALT is Hypershift. KEY_S types "hi".
fn remapping_config() -> Config {
    let mut config = config_with(|profile| {
        profile.base.insert(control("KEY_A"), key("KEY_B"));
        profile
            .base
            .insert(control("KEY_LEFTALT"), BindAction::Hypershift);
        profile
            .base
            .insert(control("KEY_S"), BindAction::Macro { name: "hi".into() });
        profile.hypershift.insert(control("KEY_A"), key("KEY_F1"));
    });
    let steps = [KeyCode::KEY_H, KeyCode::KEY_I]
        .into_iter()
        .flat_map(|code| {
            [
                MacroStep::Press { key: code.into() },
                MacroStep::Release { key: code.into() },
            ]
        })
        .collect();
    config.macros.insert("hi".into(), Macro { steps });
    config
}

const TYPED_HI: [(KeyCode, i32); 4] = [
    (KeyCode::KEY_H, 1),
    (KeyCode::KEY_H, 0),
    (KeyCode::KEY_I, 1),
    (KeyCode::KEY_I, 0),
];

#[test]
fn keys_hypershift_and_macros_are_remapped() {
    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(remapping_config());
    let mut keyboard = loopback.attach_keyboard();

    tap(&mut keyboard, KeyCode::KEY_A);
    loopback.expect_keys(&[(KeyCode::KEY_B, 1), (KeyCode::KEY_B, 0)], "KEY_A types B");

    press(&mut keyboard, KeyCode::KEY_LEFTALT);
    tap(&mut keyboard, KeyCode::KEY_A);
    release(&mut keyboard, KeyCode::KEY_LEFTALT);
    loopback.expect_keys(
        &[(KeyCode::KEY_F1, 1), (KeyCode::KEY_F1, 0)],
        "KEY_A types F1 while Hypershift is held",
    );

    tap(&mut keyboard, KeyCode::KEY_S);
    loopback.expect_keys(&TYPED_HI, "KEY_S plays the macro");
}

/// libinput compares mouse buttons only at the end of a frame.
#[test]
fn a_click_in_a_macro_arrives_as_two_frames() {
    if !uinput_available() {
        return;
    }
    let click = [
        MacroStep::Press {
            key: KeyCode::BTN_LEFT.into(),
        },
        MacroStep::Release {
            key: KeyCode::BTN_LEFT.into(),
        },
    ];
    let mut config = config_with(|profile| {
        let action = BindAction::Macro {
            name: "click".into(),
        };
        profile.base.insert(control("KEY_A"), action);
    });
    config.macros.insert(
        "click".into(),
        Macro {
            steps: click.into(),
        },
    );
    let mut loopback = Loopback::start(config);
    let mut keyboard = loopback.attach_keyboard();

    tap(&mut keyboard, KeyCode::KEY_A);
    loopback.expect_frames(&[vec![(KeyCode::BTN_LEFT, 1)], vec![(KeyCode::BTN_LEFT, 0)]]);
}

/// Uses `EVIOCREVOKE` because destroying the source would make the kernel send the
/// key-up itself, hiding a missing release.
#[test]
fn losing_a_node_releases_its_held_keys() {
    use std::os::fd::{AsRawFd, BorrowedFd};

    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(remapping_config());
    let mut keyboard = build_keyboard("tartarust-test-source");
    let path = node_path(&mut keyboard);
    let node = source_node(&path, None);
    // The duplicate shares the reader's evdev client, so revoking it revokes the reader.
    let duplicate_descriptor = unsafe { BorrowedFd::borrow_raw(node.device.as_raw_fd()) }
        .try_clone_to_owned()
        .expect("duplicate the source descriptor");
    loopback.attach(vec![node], None);

    press(&mut keyboard, KeyCode::KEY_A);
    loopback.expect_keys(&[(KeyCode::KEY_B, 1)], "KEY_A holds B");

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
    let status = unsafe {
        ioctl(
            duplicate_descriptor.as_raw_fd(),
            EVIOCREVOKE,
            std::ptr::null::<std::os::raw::c_int>(),
        )
    };
    assert_eq!(status, 0, "EVIOCREVOKE failed on the duplicated descriptor");

    // Revoking also dropped the reader's grab, so grab again before the key-up or it
    // reaches the focused window.
    let mut regrabbed = open_with_retry(&path);
    regrabbed.grab().expect("grab the source again");
    release(&mut keyboard, KeyCode::KEY_A);
    loopback.expect_keys(&[(KeyCode::KEY_B, 0)], "the lost node releases B");
}

#[test]
fn eight_keys_can_be_held_at_once() {
    const KEYS: [KeyCode; 8] = [
        KeyCode::KEY_1,
        KeyCode::KEY_2,
        KeyCode::KEY_3,
        KeyCode::KEY_4,
        KeyCode::KEY_5,
        KeyCode::KEY_Q,
        KeyCode::KEY_W,
        KeyCode::KEY_E,
    ];
    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(Config::default_single());
    let mut keyboard = loopback.attach_keyboard();

    for code in KEYS {
        press(&mut keyboard, code);
    }
    loopback.expect_keys(&KEYS.map(|code| (code, 1)), "all eight go down");
    for code in KEYS {
        release(&mut keyboard, code);
    }
    loopback.expect_keys(&KEYS.map(|code| (code, 0)), "all eight go up");
}

#[test]
fn thumb_button_is_remapped_in_four_way_mode() {
    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(config_with(|profile| {
        profile.thumb_axis_mode = ThumbAxisMode::Four;
        profile.base.insert(control("KEY_LEFTALT"), key("KEY_ESC"));
    }));
    let mut keyboard = loopback.attach_keyboard();

    for what in ["first tap", "second tap, so the first one was released"] {
        tap(&mut keyboard, KeyCode::KEY_LEFTALT);
        loopback.expect_keys(&[(KeyCode::KEY_ESC, 1), (KeyCode::KEY_ESC, 0)], what);
    }
}

#[test]
fn eight_way_mode_tells_a_diagonal_from_a_single_direction() {
    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(config_with(|profile| {
        profile.base.insert(control("KEY_PAGEUP"), key("KEY_ESC"));
    }));
    let mut keyboard = loopback.attach_keyboard();

    press(&mut keyboard, KeyCode::KEY_UP);
    press(&mut keyboard, KeyCode::KEY_RIGHT);
    loopback.expect_keys(&[(KeyCode::KEY_ESC, 1)], "both together are the diagonal");
    release(&mut keyboard, KeyCode::KEY_UP);
    release(&mut keyboard, KeyCode::KEY_RIGHT);
    loopback.expect_keys(&[(KeyCode::KEY_ESC, 0)], "both are up");

    press(&mut keyboard, KeyCode::KEY_UP);
    loopback.expect_keys(
        &[(KeyCode::KEY_UP, 1)],
        "a direction that stays alone acts without another event",
    );
    release(&mut keyboard, KeyCode::KEY_UP);
    loopback.expect_keys(&[(KeyCode::KEY_UP, 0)], "the direction is up");
}

/// Firmware v1.02 sends the grid on the NKRO node and the thumb cluster on the boot node.
#[test]
fn two_nodes_feed_one_engine() {
    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(config_with(|profile| {
        profile.base.insert(control("KEY_A"), key("KEY_B"));
        profile.base.insert(control("KEY_LEFTALT"), key("KEY_ESC"));
    }));
    let mut grid = build_keyboard("tartarust-test-grid");
    let mut thumb = build_keyboard("tartarust-test-thumb");
    let nodes = [&mut grid, &mut thumb].map(|keyboard| source_node(&node_path(keyboard), None));
    loopback.attach(nodes.into(), None);

    tap(&mut grid, KeyCode::KEY_A);
    loopback.expect_keys(&[(KeyCode::KEY_B, 1), (KeyCode::KEY_B, 0)], "grid node");
    tap(&mut thumb, KeyCode::KEY_LEFTALT);
    loopback.expect_keys(
        &[(KeyCode::KEY_ESC, 1), (KeyCode::KEY_ESC, 0)],
        "thumb node",
    );
}

#[test]
fn side_plate_and_special_buttons_of_the_mouse_are_remapped() {
    const DPI_UP: u8 = 0x0B;

    if !uinput_available() {
        return;
    }
    let mut config = Config::default_single();
    let profile = config.naga.profiles.get_mut("default").unwrap();
    for (control, action) in [("plate12-01", key("KEY_B")), ("dpi-up", key("KEY_F1"))] {
        profile.base.insert(control.parse().unwrap(), action);
    }
    let mut loopback = Loopback::start(config);
    let mut side_plate = build_keyboard("tartarust-test-plate");
    let plate_path = node_path(&mut side_plate);
    let mouse = FakeMouseLink::new();
    let (mut notices, reader) = UnixStream::pair().unwrap();
    let parts = LinkParts {
        control: MouseControl::over(Transport::over(mouse.clone())),
        notices: reader,
        find_keys: Box::new(move || Ok(source_node(&plate_path, None))),
        grab: input::grab_unchecked,
    };
    let link = MouseLinkThread::spawn(MouseLink::Dock, parts, loopback.engine_sender.clone());
    // Written only after the grab.
    wait_until("the bound button", || mouse.changed_buttons() == [DPI_UP]);

    let typed = |code| [(code, 1), (code, 0)];
    tap(&mut side_plate, KeyCode::KEY_1);
    loopback.expect_keys(&typed(KeyCode::KEY_B), "a bound key of the plate");
    tap(&mut side_plate, KeyCode::KEY_2);
    loopback.expect_keys(&typed(KeyCode::KEY_2), "one without a bind types itself");
    tap(&mut side_plate, KeyCode::KEY_F13);
    loopback.expect_keys(&typed(KeyCode::KEY_F1), "DPI up");

    press(&mut side_plate, KeyCode::KEY_1);
    loopback.expect_keys(&[(KeyCode::KEY_B, 1)], "held");
    notices.write_all(&[5, 0x0E, 4]).unwrap();
    loopback.expect_keys(&[(KeyCode::KEY_B, 0)], "goes up with the plate");
    release(&mut side_plate, KeyCode::KEY_1);
    tap(&mut side_plate, KeyCode::KEY_1);
    loopback.expect_keys(&typed(KeyCode::KEY_1), "the other plate has no bind");

    drop(link);
    assert!(
        mouse.changed_buttons().is_empty(),
        "the buttons are given back"
    );
    assert!(mouse.has_stored_settings());
}
