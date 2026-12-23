//! Needs a writable `/dev/uinput`; without it the test prints `SKIPPED` and passes.

use std::path::PathBuf;
use std::time::Duration;

use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, Device, KeyCode};

use tartarust_daemon::input;

fn uinput_available() -> bool {
    let mut keys = AttributeSet::<KeyCode>::new();
    keys.insert(KeyCode::KEY_A);
    VirtualDevice::builder()
        .and_then(|builder| builder.name("tartarust-guard-probe").with_keys(&keys))
        .and_then(|builder| builder.build())
        .is_ok()
}

/// A uinput device created without a USB id reports vendor and product `0x0000`.
fn build_non_tartarus_keyboard() -> VirtualDevice {
    let mut keys = AttributeSet::<KeyCode>::new();
    for key_code in [KeyCode::KEY_H, KeyCode::KEY_A, KeyCode::KEY_B] {
        keys.insert(key_code);
    }
    VirtualDevice::builder()
        .unwrap()
        .name("definitely-not-a-tartarus")
        .with_keys(&keys)
        .unwrap()
        .build()
        .unwrap()
}

fn node_path(device: &mut VirtualDevice) -> PathBuf {
    // The kernel populates sysfs shortly after the device is created.
    for _ in 0..100 {
        if let Ok(nodes) = device.enumerate_dev_nodes_blocking()
            && let Some(path) = nodes.flatten().next()
        {
            return path;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("device event node never appeared in sysfs");
}

fn wait_openable(path: &std::path::Path) {
    // The node appears as root:root 0600 until udev applies the `input` group.
    for _ in 0..200 {
        match Device::open(path) {
            Ok(_) => return,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("opening {}: {error}", path.display()),
        }
    }
    panic!("{} stayed permission-denied", path.display());
}

#[test]
fn grab_refuses_a_non_tartarus_device_but_unchecked_grabs_it() {
    if !uinput_available() {
        eprintln!("SKIPPED device_guard: /dev/uinput not writable here");
        return;
    }
    eprintln!("RAN device_guard: /dev/uinput available");

    let mut fake = build_non_tartarus_keyboard();
    let path = node_path(&mut fake);
    wait_openable(&path);

    let mut node = input::open_node(&path).expect("open the fake node");
    assert!(
        !input::is_tartarus(&node.device),
        "a uinput device with USB ids 0000:0000 must not be seen as the Tartarus Pro",
    );

    let error = input::grab(&mut node).expect_err("grab MUST refuse a non-Tartarus device");
    let message = format!("{error:#}");
    assert!(
        message.contains("not the Tartarus Pro") || message.contains("refusing"),
        "refusal error should explain it is not the Tartarus Pro; got: {message}",
    );

    // Shows the refusal comes from the guard, not from uinput rejecting grabs.
    input::grab_unchecked(&mut node)
        .expect("grab_unchecked must still grab the node (no Tartarus guard)");
    node.device.ungrab().expect("ungrab the now-grabbed node");

    std::mem::forget(fake);
}
