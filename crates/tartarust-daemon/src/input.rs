use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use evdev::raw_stream::RawDevice;
use evdev::{KeyCode, RelativeAxisCode};

use tartarust_protocol::mouse_link::{
    DOCK_PRODUCT_ID, NAGA_CABLE_PRODUCT_ID, NAGA_DONGLE_PRODUCT_ID,
};
use tartarust_protocol::{PRODUCT_ID, VENDOR_ID};

const SYSFS_INPUT_DIRECTORY: &str = "/sys/class/input";

/// USB `bInterfaceNumber` of the boot keyboard, which sends the thumb pad and the thumb button
/// (recorded with firmware v1.02).
pub const BOOT_INTERFACE: u8 = 0x00;
/// USB `bInterfaceNumber` of the N-key rollover keyboard, which sends the grid.
pub const NKRO_INTERFACE: u8 = 0x01;

/// USB `bInterfaceNumber` of the side plate's keyboard, on the cable, the dongle and the dock.
const MOUSE_KEYS_INTERFACE: u8 = 0x02;

pub fn is_tartarus(device: &RawDevice) -> bool {
    let usb_ids = device.input_id();
    usb_ids.vendor() == VENDOR_ID && usb_ids.product() == PRODUCT_ID
}

pub struct DeviceNode {
    pub path: PathBuf,
    /// Raw, because the synchronized one reports a release that the kernel had to drop only after
    /// the next event.
    pub device: RawDevice,
    pub kind: NodeKind,
    /// USB `bInterfaceNumber`; `None` when sysfs has none, as for uinput devices.
    pub interface: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Keyboard,
    Pointer,
    /// Usually the consumer-control node.
    Other,
}

/// Opens only nodes with the keypad's USB id. An error means that one is there and cannot be opened.
pub fn discover() -> anyhow::Result<Vec<DeviceNode>> {
    let mut nodes = Vec::new();
    for entry in std::fs::read_dir(SYSFS_INPUT_DIRECTORY)
        .context("listing the input devices")?
        .flatten()
    {
        let name = entry.file_name();
        let is_event_node = name.to_string_lossy().starts_with("event");
        let has_id = |file: &str, id: u16| {
            std::fs::read_to_string(entry.path().join("device/id").join(file))
                .is_ok_and(|text| u16::from_str_radix(text.trim(), 16) == Ok(id))
        };
        if is_event_node && has_id("vendor", VENDOR_ID) && has_id("product", PRODUCT_ID) {
            let node = open_node(Path::new("/dev/input").join(&name)).context(
                "the Tartarus Pro cannot be opened; is the udev rule installed? \
                 (sudo scripts/install-udev.sh)",
            )?;
            tracing::debug!(path = %node.path.display(), kind = ?node.kind, interface = ?node.interface, "found Tartarus Pro node");
            nodes.push(node);
        }
    }
    Ok(nodes)
}

/// The nodes to grab. The pointer node is left alone, so that the wheel reaches the desktop.
pub fn find_keyboards() -> anyhow::Result<Vec<DeviceNode>> {
    let mut nodes = discover()?;
    nodes.retain(|node| node.kind == NodeKind::Keyboard);
    Ok(nodes)
}

/// The keys of the side plate, which the special buttons send as well. The other interfaces have the
/// pointer, so nothing else of the device is opened.
pub fn find_mouse_keys(product: u16) -> anyhow::Result<DeviceNode> {
    let entries = std::fs::read_dir(SYSFS_INPUT_DIRECTORY).context("listing the input devices")?;
    let is_wanted = |name: &std::ffi::OsString| {
        let has_id = |file: &str, id: u16| {
            let path = Path::new(SYSFS_INPUT_DIRECTORY)
                .join(name)
                .join("device/id");
            std::fs::read_to_string(path.join(file))
                .is_ok_and(|text| u16::from_str_radix(text.trim(), 16) == Ok(id))
        };
        name.to_string_lossy().starts_with("event")
            && has_id("vendor", VENDOR_ID)
            && has_id("product", product)
            && interface_number(Path::new(name)) == Some(MOUSE_KEYS_INTERFACE)
    };
    let mut names = entries
        .flatten()
        .map(|entry| entry.file_name())
        .filter(is_wanted);
    let (Some(name), None) = (names.next(), names.next()) else {
        bail!("its keyboard was not found");
    };

    let node = open_node(Path::new("/dev/input").join(name)).context(
        "its keyboard cannot be opened; is the udev rule installed? (sudo scripts/install-udev.sh)",
    )?;
    if !is_mouse_keys(&node) {
        bail!("{} is not a plain keyboard", node.path.display());
    }
    Ok(node)
}

fn is_mouse_keys(node: &DeviceNode) -> bool {
    let usb_ids = node.device.input_id();
    let products = [
        NAGA_CABLE_PRODUCT_ID,
        NAGA_DONGLE_PRODUCT_ID,
        DOCK_PRODUCT_ID,
    ];
    let has_axes = node
        .device
        .supported_relative_axes()
        .is_some_and(|axes| axes.iter().next().is_some());
    usb_ids.vendor() == VENDOR_ID
        && products.contains(&usb_ids.product())
        && node.interface == Some(MOUSE_KEYS_INTERFACE)
        && node.kind == NodeKind::Keyboard
        && !has_axes
}

/// Opens by path with no vendor/product filter, for the loopback test's uinput
/// source.
pub fn open_node(path: impl AsRef<std::path::Path>) -> anyhow::Result<DeviceNode> {
    let path = path.as_ref().to_path_buf();
    let device = RawDevice::open(&path).with_context(|| format!("opening {}", path.display()))?;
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
    let sysfs_path = Path::new(SYSFS_INPUT_DIRECTORY).join(name).join("device");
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

fn classify(device: &RawDevice) -> NodeKind {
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
    if !is_tartarus(&node.device) && !is_mouse_keys(node) {
        let usb_ids = node.device.input_id();
        tracing::error!(
            path = %node.path.display(),
            vendor = format_args!("{:#06x}", usb_ids.vendor()),
            product = format_args!("{:#06x}", usb_ids.product()),
            name = node.device.name().unwrap_or("<unnamed>"),
            "refusing to grab: neither the Tartarus Pro nor the side plate of the Naga V3 Pro",
        );
        bail!(
            "refusing to EVIOCGRAB {}: USB id {:#06x}:{:#06x} is neither the Tartarus Pro \
             ({VENDOR_ID:#06x}:{PRODUCT_ID:#06x}) nor the side plate of the Naga V3 Pro",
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
