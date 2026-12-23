use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use evdev::{Device, KeyCode, RelativeAxisCode};

use tartarust_protocol::{PRODUCT_ID, VENDOR_ID};

/// USB `bInterfaceNumber` of the boot keyboard, a HID array limited to 6-key
/// rollover.
pub const BOOT_INTERFACE: u8 = 0x00;
/// USB `bInterfaceNumber` of the N-key rollover keyboard, a 22-slot keycode array.
pub const NKRO_INTERFACE: u8 = 0x01;

pub fn is_tartarus(device: &Device) -> bool {
    let usb_ids = device.input_id();
    usb_ids.vendor() == VENDOR_ID && usb_ids.product() == PRODUCT_ID
}

pub struct DeviceNode {
    pub path: PathBuf,
    pub device: Device,
    pub kind: NodeKind,
    /// USB `bInterfaceNumber`; `None` when sysfs has none, as for uinput devices.
    pub interface: Option<u8>,
}

/// `grab` is index-aligned with the nodes the plan was built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrabPlan {
    pub grab: Vec<bool>,
    pub warn_rollover: bool,
}

/// The firmware splits the keys across the two keyboard interfaces: the grid
/// arrives on the NKRO one and the thumb cluster (8-way pad and thumb button)
/// only on the boot one (observed on firmware v1.02), so every keyboard node is
/// grabbed. The pointer node is left alone so the thumbpad's mouse movement
/// reaches the OS.
pub fn plan_grabs(nodes: &[(NodeKind, Option<u8>)]) -> GrabPlan {
    let have_real_nkro = nodes.iter().any(|&(kind, interface)| {
        kind == NodeKind::Keyboard && interface.is_some_and(|number| number != BOOT_INTERFACE)
    });

    let mut grab = Vec::with_capacity(nodes.len());
    let mut any_keyboard_grabbed = false;
    for &(kind, _interface) in nodes {
        let do_grab = kind == NodeKind::Keyboard;
        if do_grab {
            any_keyboard_grabbed = true;
        }
        grab.push(do_grab);
    }

    GrabPlan {
        grab,
        warn_rollover: any_keyboard_grabbed && !have_real_nkro,
    }
}

/// Both masks are index-aligned with the nodes, and `read` implies `grab`. A node
/// that is grabbed but not read only keeps duplicate events away from the OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalogGrabPlan {
    pub grab: Vec<bool>,
    pub read: Vec<bool>,
}

/// In DRIVER mode the grid is digitally silent while the thumb keys keep arriving
/// as boot reports on [`BOOT_INTERFACE`]. If no node is confirmed as that
/// interface, every keyboard node is read so the thumb keys are not lost.
pub fn plan_grabs_analog(nodes: &[(NodeKind, Option<u8>)]) -> AnalogGrabPlan {
    let have_boot = nodes
        .iter()
        .any(|&(kind, interface)| kind == NodeKind::Keyboard && interface == Some(BOOT_INTERFACE));

    let mut grab = Vec::with_capacity(nodes.len());
    let mut read = Vec::with_capacity(nodes.len());
    for &(kind, interface) in nodes {
        let is_keyboard = kind == NodeKind::Keyboard;
        grab.push(is_keyboard);
        read.push(is_keyboard && (!have_boot || interface == Some(BOOT_INTERFACE)));
    }
    AnalogGrabPlan { grab, read }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Keyboard,
    Pointer,
    /// Usually the consumer-control node.
    Other,
}

pub fn discover() -> anyhow::Result<Vec<DeviceNode>> {
    let mut nodes = Vec::new();
    for (path, device) in evdev::enumerate() {
        if is_tartarus(&device) {
            let kind = classify(&device);
            let interface = interface_number(&path);
            tracing::info!(
                path = %path.display(),
                name = device.name().unwrap_or("<unnamed>"),
                ?kind,
                ?interface,
                "found Tartarus Pro node",
            );
            nodes.push(DeviceNode {
                path,
                device,
                kind,
                interface,
            });
        }
    }
    Ok(nodes)
}

pub fn discover_required() -> anyhow::Result<Vec<DeviceNode>> {
    let nodes = discover().context("enumerating /dev/input")?;
    if nodes.is_empty() {
        bail!(
            "no Tartarus Pro ({VENDOR_ID:#06x}:{PRODUCT_ID:#06x}) input nodes found.\n\
             Either the device is unplugged, or /dev/input/event* is not readable by your user.\n\
             Install the udev rule: sudo scripts/install-udev.sh (then re-login if prompted)."
        );
    }
    Ok(nodes)
}

/// Opens by path with no vendor/product filter, for the loopback test's uinput
/// source.
pub fn open_node(path: impl AsRef<std::path::Path>) -> anyhow::Result<DeviceNode> {
    let path = path.as_ref().to_path_buf();
    let device = Device::open(&path).with_context(|| format!("opening {}", path.display()))?;
    let kind = classify(&device);
    let interface = interface_number(&path);
    Ok(DeviceNode {
        path,
        device,
        kind,
        interface,
    })
}

fn interface_number(event_path: &Path) -> Option<u8> {
    let name = event_path.file_name()?;
    let sysfs_path = Path::new("/sys/class/input").join(name).join("device");
    let resolved = std::fs::canonicalize(sysfs_path).ok()?;

    // The USB interface directory is a few levels above the input device.
    let mut directory: &Path = &resolved;
    for _ in 0..6 {
        if let Ok(contents) = std::fs::read_to_string(directory.join("bInterfaceNumber")) {
            return u8::from_str_radix(contents.trim(), 16).ok();
        }
        directory = directory.parent()?;
    }
    None
}

fn classify(device: &Device) -> NodeKind {
    let has_keys = device
        .supported_keys()
        .is_some_and(|keys| keys.iter().any(is_keyboard_key));
    let has_relative_x = device
        .supported_relative_axes()
        .is_some_and(|axes| axes.contains(RelativeAxisCode::REL_X));

    match (has_keys, has_relative_x) {
        (true, _) => NodeKind::Keyboard,
        (false, true) => NodeKind::Pointer,
        (false, false) => NodeKind::Other,
    }
}

/// `BTN_MISC` in `input-event-codes.h`; keyboard key codes are below it.
const BUTTON_RANGE_START: u16 = 0x100;
fn is_keyboard_key(code: KeyCode) -> bool {
    code.0 < BUTTON_RANGE_START
}

/// A grab takes the device away from the whole system, so the USB id is checked
/// again here. Grab only after the virtual output device exists, or keys are lost.
pub fn grab(node: &mut DeviceNode) -> anyhow::Result<()> {
    if !is_tartarus(&node.device) {
        let usb_ids = node.device.input_id();
        tracing::error!(
            path = %node.path.display(),
            vendor = format_args!("{:#06x}", usb_ids.vendor()),
            product = format_args!("{:#06x}", usb_ids.product()),
            name = node.device.name().unwrap_or("<unnamed>"),
            "refusing to grab: not the Tartarus Pro ({VENDOR_ID:#06x}:{PRODUCT_ID:#06x}); \
             the daemon only ever grabs the Tartarus, never another device",
        );
        bail!(
            "refusing to EVIOCGRAB {}: USB id {:#06x}:{:#06x} is not the Tartarus Pro \
             ({VENDOR_ID:#06x}:{PRODUCT_ID:#06x})",
            node.path.display(),
            usb_ids.vendor(),
            usb_ids.product(),
        );
    }
    grab_unchecked(node)
}

/// Only for tests, whose uinput source has USB id `0000:0000`. Production code
/// must use [`grab`].
pub fn grab_unchecked(node: &mut DeviceNode) -> anyhow::Result<()> {
    node.device
        .grab()
        .with_context(|| format!("grabbing {}", node.path.display()))?;
    tracing::info!(path = %node.path.display(), "grabbed device");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYBOARD: NodeKind = NodeKind::Keyboard;

    #[test]
    fn boot_and_nkro_present_grabs_both() {
        let plan = plan_grabs(&[
            (KEYBOARD, Some(BOOT_INTERFACE)),
            (KEYBOARD, Some(NKRO_INTERFACE)),
        ]);
        assert_eq!(plan.grab, vec![true, true]);
        assert!(!plan.warn_rollover);
    }

    #[test]
    fn boot_only_grabs_boot_and_warns() {
        let plan = plan_grabs(&[(KEYBOARD, Some(BOOT_INTERFACE))]);
        assert_eq!(plan.grab, vec![true]);
        assert!(plan.warn_rollover);
    }

    #[test]
    fn all_interfaces_unknown_grabs_all_keyboards_and_warns() {
        let plan = plan_grabs(&[(KEYBOARD, None), (KEYBOARD, None)]);
        assert_eq!(plan.grab, vec![true, true]);
        assert!(plan.warn_rollover);
    }

    #[test]
    fn no_keyboard_node_grabs_nothing_and_does_not_warn() {
        let plan = plan_grabs(&[(NodeKind::Pointer, Some(0)), (NodeKind::Other, None)]);
        assert_eq!(plan.grab, vec![false, false]);
        assert!(!plan.warn_rollover);
    }

    #[test]
    fn nkro_present_leaves_pointer_and_other_ungrabbed() {
        let plan = plan_grabs(&[
            (KEYBOARD, Some(BOOT_INTERFACE)),
            (KEYBOARD, Some(NKRO_INTERFACE)),
            (NodeKind::Pointer, Some(2)),
            (NodeKind::Other, Some(3)),
        ]);
        assert_eq!(plan.grab, vec![true, true, false, false]);
        assert!(!plan.warn_rollover);
    }

    #[test]
    fn nkro_node_without_boot_grabs_it_no_warning() {
        let plan = plan_grabs(&[(KEYBOARD, Some(NKRO_INTERFACE))]);
        assert_eq!(plan.grab, vec![true]);
        assert!(!plan.warn_rollover);
    }

    #[test]
    fn analog_boot_and_nkro_grabs_both_reads_boot_only() {
        let plan = plan_grabs_analog(&[
            (KEYBOARD, Some(BOOT_INTERFACE)),
            (KEYBOARD, Some(NKRO_INTERFACE)),
        ]);
        assert_eq!(plan.grab, vec![true, true]);
        assert_eq!(plan.read, vec![true, false]);
    }

    #[test]
    fn analog_boot_only_grabs_and_reads_it() {
        let plan = plan_grabs_analog(&[(KEYBOARD, Some(BOOT_INTERFACE))]);
        assert_eq!(plan.grab, vec![true]);
        assert_eq!(plan.read, vec![true]);
    }

    #[test]
    fn analog_all_interfaces_unknown_grabs_and_reads_all_keyboards() {
        let plan = plan_grabs_analog(&[(KEYBOARD, None), (KEYBOARD, None)]);
        assert_eq!(plan.grab, vec![true, true]);
        assert_eq!(plan.read, vec![true, true]);
    }

    #[test]
    fn analog_nkro_only_falls_back_to_reading_it() {
        let plan = plan_grabs_analog(&[(KEYBOARD, Some(NKRO_INTERFACE))]);
        assert_eq!(plan.grab, vec![true]);
        assert_eq!(plan.read, vec![true]);
    }

    #[test]
    fn analog_no_keyboard_nodes_grabs_and_reads_nothing() {
        let plan = plan_grabs_analog(&[(NodeKind::Pointer, Some(2)), (NodeKind::Other, None)]);
        assert_eq!(plan.grab, vec![false, false]);
        assert_eq!(plan.read, vec![false, false]);
    }

    #[test]
    fn analog_pointer_and_other_never_grabbed_or_read() {
        let plan = plan_grabs_analog(&[
            (KEYBOARD, Some(BOOT_INTERFACE)),
            (KEYBOARD, Some(NKRO_INTERFACE)),
            (NodeKind::Pointer, Some(2)),
            (NodeKind::Other, Some(3)),
        ]);
        assert_eq!(plan.grab, vec![true, true, false, false]);
        assert_eq!(plan.read, vec![true, false, false, false]);
    }
}
