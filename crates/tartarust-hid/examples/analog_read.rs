use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use tartarust_hid::{AnalogReader, HidError};
use tartarust_protocol::ANALOG_KEY_COUNT;

const CAPTURE_SECONDS: u64 = 8;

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
        SaFlags::empty(), // no SA_RESTART: poll() returns EINTR so the loop notices the flag
        SigSet::empty(),
    );
    // SAFETY: `on_sigint` only stores to an atomic and returns, so it is async-signal-safe.
    unsafe { sigaction(Signal::SIGINT, &action) }
        .map_err(|error| anyhow::anyhow!("sigaction: {error}"))?;
    Ok(())
}

#[derive(Default, Clone)]
struct KeyStatistics {
    active_frames: u64,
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
    println!("analog input interface: {}", reader.input_path().display());

    match reader.device_mode() {
        Ok(0x03) => println!("device mode: 0x03 (DRIVER) — analog enabled, control fd survived"),
        Ok(mode) => println!("device mode: 0x{mode:02x} (expected 0x03 DRIVER)"),
        Err(error) => eprintln!("note: could not read back device mode ({error})"),
    }

    println!("\n>>> Polling interface 1 for analog frames for {CAPTURE_SECONDS}s. <<<");
    println!(">>> Press keys on the KEYPAD (not this terminal) to see pressure values. <<<\n");

    let mut statistics = vec![KeyStatistics::default(); ANALOG_KEY_COUNT];
    let mut frames = 0u64;
    let deadline = Instant::now() + Duration::from_secs(CAPTURE_SECONDS);

    while Instant::now() < deadline {
        if INTERRUPTED.load(Ordering::SeqCst) {
            println!("\n(interrupted — restoring NORMAL)");
            break;
        }
        match reader.poll(Duration::from_millis(200))? {
            Some(frame) => {
                frames += 1;
                for (index, &pressure) in frame.pressures.iter().enumerate() {
                    if pressure != 0 {
                        statistics[index].active_frames += 1;
                        statistics[index].peak = statistics[index].peak.max(pressure);
                    }
                }
            }
            None => continue,
        }
    }

    report(frames, &statistics);
    Ok(())
}

fn report(frames: u64, statistics: &[KeyStatistics]) {
    println!("\n=== CAPTURE RESULT ===");
    println!("{frames} analog frame(s) (report 0x06) decoded.");
    if frames == 0 {
        println!("No analog frames seen. Either no keys were pressed, or reports only emit on");
        println!("key-state change (idle silence is NOT a failure). Re-run and press keypad keys.");
        return;
    }
    let any_active = statistics
        .iter()
        .any(|statistic| statistic.active_frames > 0);
    if !any_active {
        println!("Frames streamed but every byte stayed zero — no key registered pressure.");
        return;
    }

    println!("Per-key-index activity (byte index : frames active : peak pressure):");
    for (index, statistic) in statistics.iter().enumerate() {
        if statistic.active_frames > 0 {
            println!(
                "  byte[{index:2}] : {:4} frames : peak 0x{:02X}",
                statistic.active_frames, statistic.peak
            );
        }
    }
    println!("\nIntermediate (non-0x00/0xFF) peaks confirm analog pressure tracking.");
}
