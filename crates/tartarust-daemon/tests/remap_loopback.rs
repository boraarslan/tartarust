//! Keys travel from one uinput device through the reader, the engine and the output
//! thread to another. Needs a writable `/dev/uinput`.

mod support;

use std::collections::HashSet;
use std::sync::{Arc, RwLock};

use evdev::KeyCode;

use tartarust_daemon::pipeline;
use tartarust_daemon::state::Config;
use tartarust_ipc::model::{BindAction, Macro, MacroStep, Profile, ThumbAxisMode};

use support::{
    Loopback, build_keyboard, grabbed_node, no_claimed_keys, node_path, open_with_retry, press,
    release, tap, uinput_available,
};

fn key(name: &str) -> BindAction {
    BindAction::Key {
        keys: vec![name.into()],
    }
}

fn config_with(edit: impl FnOnce(&mut Profile)) -> Config {
    let mut config = Config::default_single();
    edit(config.profiles.get_mut("default").expect("default profile"));
    config
}

/// KEY_A types B, and F1 with Hypershift. KEY_LEFTALT is Hypershift. KEY_B types "hi".
fn remapping_config() -> Config {
    let mut config = config_with(|profile| {
        profile.base.insert("KEY_A".into(), key("KEY_B"));
        profile
            .base
            .insert("KEY_LEFTALT".into(), BindAction::Hypershift);
        profile
            .base
            .insert("KEY_B".into(), BindAction::Macro { name: "hi".into() });
        profile.hypershift.insert("KEY_A".into(), key("KEY_F1"));
    });
    let steps = ["KEY_H", "KEY_I"]
        .into_iter()
        .flat_map(|key_name| {
            [
                MacroStep::Press {
                    key_name: key_name.into(),
                },
                MacroStep::Release {
                    key_name: key_name.into(),
                },
            ]
        })
        .collect();
    config.macros.insert(
        "hi".into(),
        Macro {
            name: "hi".into(),
            steps,
        },
    );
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
    let mut keyboard = loopback.attach_keyboard(&no_claimed_keys());

    tap(&mut keyboard, KeyCode::KEY_A);
    loopback.expect_keys(&[(KeyCode::KEY_B, 1), (KeyCode::KEY_B, 0)], "KEY_A types B");

    press(&mut keyboard, KeyCode::KEY_LEFTALT);
    tap(&mut keyboard, KeyCode::KEY_A);
    release(&mut keyboard, KeyCode::KEY_LEFTALT);
    loopback.expect_keys(
        &[(KeyCode::KEY_F1, 1), (KeyCode::KEY_F1, 0)],
        "KEY_A types F1 while Hypershift is held",
    );

    tap(&mut keyboard, KeyCode::KEY_B);
    loopback.expect_keys(&TYPED_HI, "KEY_B plays the macro");
}

/// libinput compares mouse buttons only at the end of a frame.
#[test]
fn a_click_in_a_macro_arrives_as_two_frames() {
    if !uinput_available() {
        return;
    }
    let click = [
        MacroStep::Press {
            key_name: "BTN_LEFT".into(),
        },
        MacroStep::Release {
            key_name: "BTN_LEFT".into(),
        },
    ];
    let mut config = config_with(|profile| {
        let action = BindAction::Macro {
            name: "click".into(),
        };
        profile.base.insert("KEY_A".into(), action);
    });
    config.macros.insert(
        "click".into(),
        Macro {
            name: "click".into(),
            steps: click.into(),
        },
    );
    let mut loopback = Loopback::start(config);
    let mut keyboard = loopback.attach_keyboard(&no_claimed_keys());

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
    let node = grabbed_node(&path);
    // The duplicate shares the reader's evdev client, so revoking it revokes the reader.
    let duplicate_descriptor = unsafe { BorrowedFd::borrow_raw(node.device.as_raw_fd()) }
        .try_clone_to_owned()
        .expect("duplicate the source descriptor");
    pipeline::spawn_reader(node, loopback.engine_sender.clone(), no_claimed_keys());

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
    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(Config::default_single());
    let mut keyboard = loopback.attach_keyboard(&no_claimed_keys());

    for code in NUMBER_KEYS {
        press(&mut keyboard, code);
    }
    loopback.expect_keys(&NUMBER_KEYS.map(|code| (code, 1)), "all eight go down");
    for code in NUMBER_KEYS {
        release(&mut keyboard, code);
    }
    loopback.expect_keys(&NUMBER_KEYS.map(|code| (code, 0)), "all eight go up");
}

#[test]
fn claimed_keys_are_dropped_for_the_whole_hold() {
    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(remapping_config());
    let claimed_keys = Arc::new(RwLock::new(HashSet::from([KeyCode::KEY_A.0])));
    let mut keyboard = loopback.attach_keyboard(&claimed_keys);

    tap(&mut keyboard, KeyCode::KEY_A);
    tap(&mut keyboard, KeyCode::KEY_B);
    loopback.expect_keys(&TYPED_HI, "a claimed key does nothing, another one works");

    claimed_keys.write().unwrap().clear();
    press(&mut keyboard, KeyCode::KEY_A);
    loopback.expect_keys(&[(KeyCode::KEY_B, 1)], "a freed key works again");
    claimed_keys.write().unwrap().insert(KeyCode::KEY_A.0);
    release(&mut keyboard, KeyCode::KEY_A);
    loopback.expect_keys(
        &[(KeyCode::KEY_B, 0)],
        "a key claimed while it is held still releases",
    );

    press(&mut keyboard, KeyCode::KEY_A);
    // A dropped event has no output to wait for. This later tap arriving proves that the
    // reader has already decided about KEY_A.
    tap(&mut keyboard, KeyCode::KEY_H);
    loopback.expect_keys(
        &[(KeyCode::KEY_H, 1), (KeyCode::KEY_H, 0)],
        "an unbound key passes through",
    );
    claimed_keys.write().unwrap().clear();
    release(&mut keyboard, KeyCode::KEY_A);
    loopback.expect_silence("the release of a dropped press is dropped too");
}

#[test]
fn thumb_button_is_remapped_in_four_way_mode() {
    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(config_with(|profile| {
        profile.thumb_axis_mode = ThumbAxisMode::Four;
        profile.base.insert("KEY_LEFTALT".into(), key("KEY_ESC"));
    }));
    let mut keyboard = loopback.attach_keyboard(&no_claimed_keys());

    for what in ["first tap", "second tap, so the first one was released"] {
        tap(&mut keyboard, KeyCode::KEY_LEFTALT);
        loopback.expect_keys(&[(KeyCode::KEY_ESC, 1), (KeyCode::KEY_ESC, 0)], what);
    }
}

/// Firmware v1.02 sends the grid on the NKRO node and the thumb cluster on the boot node.
#[test]
fn two_nodes_feed_one_engine() {
    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(config_with(|profile| {
        profile.base.insert("KEY_A".into(), key("KEY_B"));
        profile.base.insert("KEY_LEFTALT".into(), key("KEY_ESC"));
    }));
    let mut grid = loopback.attach_keyboard(&no_claimed_keys());
    let mut thumb = loopback.attach_keyboard(&no_claimed_keys());

    tap(&mut grid, KeyCode::KEY_A);
    loopback.expect_keys(&[(KeyCode::KEY_B, 1), (KeyCode::KEY_B, 0)], "grid node");
    tap(&mut thumb, KeyCode::KEY_LEFTALT);
    loopback.expect_keys(
        &[(KeyCode::KEY_ESC, 1), (KeyCode::KEY_ESC, 0)],
        "thumb node",
    );
}
