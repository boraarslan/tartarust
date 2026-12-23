use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use tartarust_hid::{AnalogReader, HidError};
use tartarust_protocol::ANALOG_KEY_COUNT;

const PRESS_THRESHOLD: u8 = 0x10;
/// Below [`PRESS_THRESHOLD`] so a value hovering near it does not chatter.
const RELEASE_THRESHOLD: u8 = 0x08;

/// A raw SIGINT kills the process without running `Drop`, which would leave the keypad in DRIVER
/// mode. The handler only sets this flag.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sigint(_signal: i32) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

#[allow(unsafe_code)]
fn install_sigint_handler() -> Result<()> {
    use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};
    let action = SigAction::new(
        SigHandler::Handler(on_sigint),
        SaFlags::empty(),
        SigSet::empty(),
    );
    // SAFETY: `on_sigint` only stores to an atomic and returns, so it is async-signal-safe.
    unsafe { sigaction(Signal::SIGINT, &action) }
        .map_err(|error| anyhow::anyhow!("sigaction: {error}"))?;
    Ok(())
}

#[derive(Default, Clone, Copy)]
struct KeyTracker {
    pressed: bool,
    peak: u8,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .init();

    install_sigint_handler()?;

    let mut reader = match AnalogReader::open() {
        Ok(reader) => reader,
        Err(HidError::DeviceNotFound) => {
            eprintln!("Tartarus Pro not found (need both interface 1 and 2). Plugged in?");
            std::process::exit(2);
        }
        Err(error) if error.is_permission_denied() => {
            eprintln!("permission denied — udev rule not installed; run as root for a one-off.");
            std::process::exit(13);
        }
        Err(error) => return Err(error.into()),
    };

    match reader.device_mode() {
        Ok(0x03) => {}
        Ok(mode) => eprintln!("warning: device mode is 0x{mode:02x}, expected 0x03 (DRIVER)"),
        Err(error) => eprintln!("note: could not read back device mode ({error})"),
    }

    println!("DRIVER mode active on {}.", reader.input_path().display());
    println!("Press keypad keys ONE AT A TIME. Each release prints its byte index + peak.");
    println!("Press Ctrl-C when done (NORMAL mode is restored on exit).\n");

    let mut trackers = [KeyTracker::default(); ANALOG_KEY_COUNT];
    let mut presses = 0u64;

    while !INTERRUPTED.load(Ordering::SeqCst) {
        let frame = match reader.poll(Duration::from_millis(200))? {
            Some(frame) => frame,
            None => continue,
        };

        for (index, &pressure) in frame.pressures.iter().enumerate() {
            let tracker = &mut trackers[index];
            if tracker.pressed {
                tracker.peak = tracker.peak.max(pressure);
                if pressure <= RELEASE_THRESHOLD {
                    presses += 1;
                    println!("  #{presses:<3} byte[{index:2}] = 0x{:02X}", tracker.peak);
                    tracker.pressed = false;
                    tracker.peak = 0;
                }
            } else if pressure >= PRESS_THRESHOLD {
                tracker.pressed = true;
                tracker.peak = pressure;
            }
        }
    }

    println!("\n(interrupted — restoring NORMAL)");
    println!("{presses} key press(es) detected.");
    Ok(())
}
