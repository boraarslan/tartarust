//! The daemon may only ever grab a supported device. Needs a writable `/dev/uinput`.

mod support;

use tartarust_daemon::input;

use support::{build_keyboard, node_path, open_with_retry, uinput_available};

#[test]
fn grab_refuses_a_non_tartarus_device_but_unchecked_grabs_it() {
    if !uinput_available() {
        return;
    }
    let mut keyboard = build_keyboard("definitely-not-a-tartarus");
    let path = node_path(&mut keyboard);
    drop(open_with_retry(&path));

    let mut node = input::open_node(&path).expect("open the node");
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
}
